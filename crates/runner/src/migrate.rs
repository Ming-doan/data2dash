//! Safe Docker-to-native ownership and project GID migration (`remap-ownership`).

use std::{
    collections::{HashMap, HashSet},
    ffi::{OsStr, OsString},
    fs::{self, File},
    ops::RangeInclusive,
    os::unix::ffi::{OsStrExt, OsStringExt},
    path::{Component, Path, PathBuf},
};

use rusqlite::{Connection, TransactionBehavior, params};
use rustix::{
    fd::{AsFd, OwnedFd},
    fs::{
        AtFlags, FileType, Mode, OFlags, chmodat, chownat, fchmod, fchown, openat, readlinkat,
        statat,
    },
    process::getuid,
};

use crate::{
    launcher::ids::{IdentityMode, ResolvedIds, SANDBOX_UID, is_gid_used, read_host_used_gids},
    layout::MARKER,
};

/// CLI entry point for `data2dash-runner remap-ownership --dir <path>`.
pub fn run_cli(args: &[String]) -> Result<(), String> {
    let dir = match args {
        [flag, path] if flag == "--dir" => Path::new(path),
        [arg] if !arg.starts_with('-') => Path::new(arg),
        _ => return Err("usage: data2dash-runner remap-ownership --dir <path>".to_owned()),
    };

    if !getuid().is_root() {
        return Err("remap-ownership must run as root".to_owned());
    }

    let ids = ResolvedIds::resolve().map_err(|e| e.to_string())?;
    if ids.mode != IdentityMode::Native {
        return Err(
            "native system users (data2dash, data2dash-agent, data2dash-sandbox) must exist first"
                .to_owned(),
        );
    }
    let used_gids = read_host_used_gids().map_err(|e| e.to_string())?;
    remap_ownership_dir(dir, &ids, &used_gids, true)
}

/// Remaps file ownership and `state/projects.db` GIDs inside `dir` using `O_NOFOLLOW` traversal.
///
/// Rejects symlinks, device nodes, FIFOs, sockets, and multi-linked files (`nlink > 1`) so an
/// untrusted file inside the copied tree cannot escape `dir` or affect host files.
pub fn remap_ownership_dir(
    dir: &Path,
    ids: &ResolvedIds,
    used_gids: &[RangeInclusive<u32>],
    apply_chown: bool,
) -> Result<(), String> {
    let root_fd = open_dir_nofollow(rustix::fs::CWD, dir)?;
    let marker_st = statat(&root_fd, MARKER, AtFlags::SYMLINK_NOFOLLOW).map_err(|_| {
        format!(
            "{} is not a Data2Dash runner data folder (missing {MARKER})",
            dir.display()
        )
    })?;
    if FileType::from_raw_mode(marker_st.st_mode) != FileType::RegularFile {
        return Err(format!(
            "{MARKER} in {} is not a regular file",
            dir.display()
        ));
    }

    let gid_map = remap_projects_db(&root_fd, dir, ids, used_gids)?;

    // Top-level directory ownership and mode.
    set_dir_owner_mode(&root_fd, 0o711, ids.d2d_uid, ids.d2d_gid, apply_chown)?;

    let entries = read_dir_names(dir)?;
    for name in entries {
        let st = statat(&root_fd, name.as_os_str(), AtFlags::SYMLINK_NOFOLLOW)
            .map_err(|e| format!("stat {}: {e}", name.to_string_lossy()))?;
        let ftype = FileType::from_raw_mode(st.st_mode);
        let name_str = name.to_string_lossy();

        match (ftype, name_str.as_ref()) {
            (FileType::Directory, "secrets") | (FileType::Directory, "state") => {
                let sub_fd = open_dir_nofollow(&root_fd, Path::new(&name))?;
                let sub_dir = dir.join(&name);
                walk_uniform(
                    &sub_fd,
                    &sub_dir,
                    &sub_dir,
                    0o700,
                    ids.d2d_uid,
                    ids.d2d_gid,
                    apply_chown,
                )?;
            }
            (FileType::Directory, "agent") => {
                let agent_fd = open_dir_nofollow(&root_fd, Path::new("agent"))?;
                remap_agent_tree(&agent_fd, &dir.join("agent"), ids, apply_chown)?;
            }
            (FileType::Directory, "projects") => {
                let projects_fd = open_dir_nofollow(&root_fd, Path::new("projects"))?;
                remap_projects_tree(
                    &projects_fd,
                    &dir.join("projects"),
                    &gid_map,
                    ids,
                    apply_chown,
                )?;
            }
            (FileType::Directory, "lost+found") if read_dir_names(&dir.join(&name))?.is_empty() => {
            }
            (FileType::Directory, other) => {
                let sub_fd = open_dir_nofollow(&root_fd, Path::new(&name))?;
                let sub_dir = dir.join(other);
                let mode = st.st_mode & 0o777;
                walk_uniform(
                    &sub_fd,
                    &sub_dir,
                    &sub_dir,
                    mode,
                    ids.d2d_uid,
                    ids.d2d_gid,
                    apply_chown,
                )?;
            }
            (FileType::RegularFile, _) => {
                check_regular_file(&st, &dir.join(&name))?;
                let mode = if matches!(name_str.as_ref(), "identity.json" | "runner.json") {
                    0o600
                } else {
                    st.st_mode & 0o777
                };
                set_file_owner_mode(&root_fd, &name, mode, ids.d2d_uid, ids.d2d_gid, apply_chown)?;
            }
            (FileType::Symlink, _) => {
                remap_intra_folder_symlink(
                    dir,
                    &root_fd,
                    dir,
                    &name,
                    ids.d2d_uid,
                    ids.d2d_gid,
                    apply_chown,
                )?;
            }
            _ => {
                return Err(format!(
                    "refusing unsupported entry type at {}",
                    dir.join(&name).display()
                ));
            }
        }
    }

    Ok(())
}

fn remap_projects_db(
    root_fd: &OwnedFd,
    root: &Path,
    ids: &ResolvedIds,
    used_gids: &[RangeInclusive<u32>],
) -> Result<HashMap<String, u32>, String> {
    let state_st = match statat(root_fd, "state", AtFlags::SYMLINK_NOFOLLOW) {
        Ok(st) => st,
        Err(rustix::io::Errno::NOENT) => return Ok(HashMap::new()),
        Err(e) => return Err(format!("stat state: {e}")),
    };
    if FileType::from_raw_mode(state_st.st_mode) != FileType::Directory {
        return Err("state is not a directory".to_owned());
    }
    let state_fd = open_dir_nofollow(root_fd, Path::new("state"))?;
    let db_st = match statat(&state_fd, "projects.db", AtFlags::SYMLINK_NOFOLLOW) {
        Ok(st) => st,
        Err(rustix::io::Errno::NOENT) => return Ok(HashMap::new()),
        Err(e) => return Err(format!("stat state/projects.db: {e}")),
    };
    if FileType::from_raw_mode(db_st.st_mode) != FileType::RegularFile {
        return Err("state/projects.db is not a regular file".to_owned());
    }
    check_regular_file(&db_st, &root.join("state/projects.db"))?;

    let db_path = root.join("state/projects.db");
    let mut conn =
        Connection::open(&db_path).map_err(|e| format!("open {}: {e}", db_path.display()))?;
    conn.execute_batch("PRAGMA busy_timeout = 5000;")
        .map_err(|e| format!("configure projects.db: {e}"))?;

    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| format!("begin projects.db transaction: {e}"))?;

    let has_table: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'projects')",
            [],
            |row| row.get(0),
        )
        .map_err(|e| format!("inspect projects.db schema: {e}"))?;
    if !has_table {
        tx.commit()
            .map_err(|e| format!("commit projects.db: {e}"))?;
        return Ok(HashMap::new());
    }

    let mut project_ids = Vec::new();
    {
        let mut stmt = tx
            .prepare("SELECT project_id FROM projects ORDER BY gid ASC")
            .map_err(|e| format!("query projects.db: {e}"))?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|e| format!("read projects.db: {e}"))?;
        for row in rows {
            project_ids.push(row.map_err(|e| format!("read project row: {e}"))?);
        }
    }

    let mut allocated = HashSet::new();
    let mut map = HashMap::with_capacity(project_ids.len());
    let mut next_gid = ids.project_gid_min;

    for project_id in project_ids {
        while next_gid <= ids.project_gid_max
            && (is_gid_used(next_gid, used_gids) || allocated.contains(&next_gid))
        {
            next_gid = next_gid.saturating_add(1);
        }
        if next_gid > ids.project_gid_max {
            return Err(format!(
                "project GID pool ({}..={}) exhausted during migration",
                ids.project_gid_min, ids.project_gid_max
            ));
        }
        allocated.insert(next_gid);
        tx.execute(
            "UPDATE projects SET gid = ?1 WHERE project_id = ?2",
            params![next_gid, project_id],
        )
        .map_err(|e| format!("update project {project_id} GID: {e}"))?;
        map.insert(project_id, next_gid);
        next_gid = next_gid.saturating_add(1);
    }

    tx.commit()
        .map_err(|e| format!("commit projects.db: {e}"))?;
    let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
    Ok(map)
}

fn remap_agent_tree(
    agent_fd: &OwnedFd,
    agent_dir: &Path,
    ids: &ResolvedIds,
    apply_chown: bool,
) -> Result<(), String> {
    set_dir_owner_mode(agent_fd, 0o750, ids.d2d_uid, ids.agent_gid, apply_chown)?;

    for name in read_dir_names(agent_dir)? {
        let st = statat(agent_fd, name.as_os_str(), AtFlags::SYMLINK_NOFOLLOW)
            .map_err(|e| format!("stat agent/{}: {e}", name.to_string_lossy()))?;
        let ftype = FileType::from_raw_mode(st.st_mode);
        let name_str = name.to_string_lossy();

        match (ftype, name_str.as_ref()) {
            (FileType::Directory, "empty") => {
                let sub_fd = open_dir_nofollow(agent_fd, Path::new("empty"))?;
                let empty_dir = agent_dir.join("empty");
                walk_uniform(
                    &sub_fd,
                    &empty_dir,
                    &empty_dir,
                    0o550,
                    ids.d2d_uid,
                    ids.agent_gid,
                    apply_chown,
                )?;
            }
            (FileType::Directory, "bin" | "home" | "tmp") => {
                let sub_fd = open_dir_nofollow(agent_fd, Path::new(&name))?;
                let sub_dir = agent_dir.join(&name);
                walk_uniform(
                    &sub_fd,
                    &sub_dir,
                    &sub_dir,
                    0o700,
                    ids.agent_uid,
                    ids.agent_gid,
                    apply_chown,
                )?;
            }
            (FileType::Directory, _) => {
                let sub_fd = open_dir_nofollow(agent_fd, Path::new(&name))?;
                let sub_dir = agent_dir.join(&name);
                walk_uniform(
                    &sub_fd,
                    &sub_dir,
                    &sub_dir,
                    st.st_mode & 0o777,
                    ids.agent_uid,
                    ids.agent_gid,
                    apply_chown,
                )?;
            }
            (FileType::RegularFile, _) => {
                check_regular_file(&st, &agent_dir.join(&name))?;
                set_file_owner_mode(
                    agent_fd,
                    &name,
                    st.st_mode & 0o777,
                    ids.agent_uid,
                    ids.agent_gid,
                    apply_chown,
                )?;
            }
            (FileType::Symlink, _) => {
                remap_intra_folder_symlink(
                    agent_dir,
                    agent_fd,
                    agent_dir,
                    &name,
                    ids.agent_uid,
                    ids.agent_gid,
                    apply_chown,
                )?;
            }
            _ => {
                return Err(format!(
                    "refusing unsupported entry type at {}",
                    agent_dir.join(&name).display()
                ));
            }
        }
    }
    Ok(())
}

fn remap_projects_tree(
    projects_fd: &OwnedFd,
    projects_dir: &Path,
    gid_map: &HashMap<String, u32>,
    ids: &ResolvedIds,
    apply_chown: bool,
) -> Result<(), String> {
    set_dir_owner_mode(projects_fd, 0o711, ids.d2d_uid, ids.d2d_gid, apply_chown)?;

    for name in read_dir_names(projects_dir)? {
        let st = statat(projects_fd, name.as_os_str(), AtFlags::SYMLINK_NOFOLLOW)
            .map_err(|e| format!("stat projects/{}: {e}", name.to_string_lossy()))?;
        let name_str = name.to_string_lossy();
        if FileType::from_raw_mode(st.st_mode) != FileType::Directory {
            return Err(format!(
                "refusing non-directory entry {}",
                projects_dir.join(&name).display()
            ));
        }
        let proj_gid = gid_map.get(name_str.as_ref()).copied().ok_or_else(|| {
            format!(
                "project directory {} has no entry in state/projects.db",
                projects_dir.join(&name).display()
            )
        })?;
        let proj_fd = open_dir_nofollow(projects_fd, Path::new(&name))?;
        remap_single_project(
            &proj_fd,
            &projects_dir.join(&name),
            proj_gid,
            ids,
            apply_chown,
        )?;
    }
    Ok(())
}

fn remap_single_project(
    proj_fd: &OwnedFd,
    proj_dir: &Path,
    proj_gid: u32,
    ids: &ResolvedIds,
    apply_chown: bool,
) -> Result<(), String> {
    set_dir_owner_mode(proj_fd, 0o750, ids.d2d_uid, proj_gid, apply_chown)?;

    for name in read_dir_names(proj_dir)? {
        let st = statat(proj_fd, name.as_os_str(), AtFlags::SYMLINK_NOFOLLOW)
            .map_err(|e| format!("stat {}: {e}", proj_dir.join(&name).display()))?;
        let ftype = FileType::from_raw_mode(st.st_mode);
        let name_str = name.to_string_lossy();
        match (ftype, name_str.as_ref()) {
            (FileType::Directory, "data") => {
                let data_fd = open_dir_nofollow(proj_fd, Path::new("data"))?;
                let data_dir = proj_dir.join("data");
                walk_project_subtree(
                    &data_fd,
                    &data_dir,
                    &data_dir,
                    0o2750,
                    proj_gid,
                    false,
                    ids,
                    apply_chown,
                )?;
            }
            (FileType::Directory, "work") => {
                let work_fd = open_dir_nofollow(proj_fd, Path::new("work"))?;
                let work_dir = proj_dir.join("work");
                walk_project_subtree(
                    &work_fd,
                    &work_dir,
                    &work_dir,
                    0o2770,
                    proj_gid,
                    true,
                    ids,
                    apply_chown,
                )?;
            }
            (FileType::Directory, _) => {
                let sub_fd = open_dir_nofollow(proj_fd, Path::new(&name))?;
                let sub_dir = proj_dir.join(&name);
                walk_project_subtree(
                    &sub_fd,
                    &sub_dir,
                    &sub_dir,
                    st.st_mode & 0o7777,
                    proj_gid,
                    false,
                    ids,
                    apply_chown,
                )?;
            }
            (FileType::RegularFile, _) => {
                check_regular_file(&st, &proj_dir.join(&name))?;
                set_file_owner_mode(
                    proj_fd,
                    &name,
                    st.st_mode & 0o777,
                    ids.d2d_uid,
                    proj_gid,
                    apply_chown,
                )?;
            }
            (FileType::Symlink, _) => {
                remap_intra_folder_symlink(
                    proj_dir,
                    proj_fd,
                    proj_dir,
                    &name,
                    ids.d2d_uid,
                    proj_gid,
                    apply_chown,
                )?;
            }
            _ => {
                return Err(format!(
                    "refusing unsupported entry type at {}",
                    proj_dir.join(&name).display()
                ));
            }
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn walk_project_subtree(
    dir_fd: &OwnedFd,
    scope_root: &Path,
    dir: &Path,
    dir_mode: u32,
    proj_gid: u32,
    preserve_sandbox_uid: bool,
    ids: &ResolvedIds,
    apply_chown: bool,
) -> Result<(), String> {
    let dir_st = rustix::fs::fstat(dir_fd).map_err(|e| format!("fstat {}: {e}", dir.display()))?;
    let dir_uid = if preserve_sandbox_uid
        && (dir_st.st_uid == SANDBOX_UID || dir_st.st_uid == ids.sandbox_uid)
    {
        ids.sandbox_uid
    } else {
        ids.d2d_uid
    };
    set_dir_owner_mode(dir_fd, dir_mode, dir_uid, proj_gid, apply_chown)?;

    for name in read_dir_names(dir)? {
        let st = statat(dir_fd, name.as_os_str(), AtFlags::SYMLINK_NOFOLLOW)
            .map_err(|e| format!("stat {}: {e}", dir.join(&name).display()))?;
        match FileType::from_raw_mode(st.st_mode) {
            FileType::Directory => {
                let sub_fd = open_dir_nofollow(dir_fd, Path::new(&name))?;
                let child_mode = st.st_mode & 0o7777;
                walk_project_subtree(
                    &sub_fd,
                    scope_root,
                    &dir.join(&name),
                    child_mode,
                    proj_gid,
                    preserve_sandbox_uid,
                    ids,
                    apply_chown,
                )?;
            }
            FileType::RegularFile => {
                check_regular_file(&st, &dir.join(&name))?;
                let file_uid = if preserve_sandbox_uid
                    && (st.st_uid == SANDBOX_UID || st.st_uid == ids.sandbox_uid)
                {
                    ids.sandbox_uid
                } else {
                    ids.d2d_uid
                };
                set_file_owner_mode(
                    dir_fd,
                    &name,
                    st.st_mode & 0o777,
                    file_uid,
                    proj_gid,
                    apply_chown,
                )?;
            }
            FileType::Symlink => {
                let link_uid = if preserve_sandbox_uid
                    && (st.st_uid == SANDBOX_UID || st.st_uid == ids.sandbox_uid)
                {
                    ids.sandbox_uid
                } else {
                    ids.d2d_uid
                };
                remap_intra_folder_symlink(
                    scope_root,
                    dir_fd,
                    dir,
                    &name,
                    link_uid,
                    proj_gid,
                    apply_chown,
                )?;
            }
            _ => {
                return Err(format!(
                    "refusing unsupported entry type at {}",
                    dir.join(&name).display()
                ));
            }
        }
    }
    Ok(())
}

fn walk_uniform(
    dir_fd: &OwnedFd,
    scope_root: &Path,
    dir: &Path,
    top_mode: u32,
    uid: u32,
    gid: u32,
    apply_chown: bool,
) -> Result<(), String> {
    set_dir_owner_mode(dir_fd, top_mode, uid, gid, apply_chown)?;
    for name in read_dir_names(dir)? {
        let st = statat(dir_fd, name.as_os_str(), AtFlags::SYMLINK_NOFOLLOW)
            .map_err(|e| format!("stat {}: {e}", dir.join(&name).display()))?;
        match FileType::from_raw_mode(st.st_mode) {
            FileType::Directory => {
                let sub_fd = open_dir_nofollow(dir_fd, Path::new(&name))?;
                walk_uniform(
                    &sub_fd,
                    scope_root,
                    &dir.join(&name),
                    st.st_mode & 0o7777,
                    uid,
                    gid,
                    apply_chown,
                )?;
            }
            FileType::RegularFile => {
                check_regular_file(&st, &dir.join(&name))?;
                set_file_owner_mode(dir_fd, &name, st.st_mode & 0o777, uid, gid, apply_chown)?;
            }
            FileType::Symlink => {
                remap_intra_folder_symlink(scope_root, dir_fd, dir, &name, uid, gid, apply_chown)?;
            }
            _ => {
                return Err(format!(
                    "refusing unsupported entry type at {}",
                    dir.join(&name).display()
                ));
            }
        }
    }
    Ok(())
}

fn remap_intra_folder_symlink(
    scope_root: &Path,
    dir_fd: &OwnedFd,
    link_dir: &Path,
    name: &OsStr,
    uid: u32,
    gid: u32,
    apply_chown: bool,
) -> Result<(), String> {
    let raw = readlinkat(dir_fd, name, Vec::new())
        .map_err(|e| format!("readlink {}: {e}", link_dir.join(name).display()))?;
    let target = PathBuf::from(OsString::from_vec(raw.into_bytes()));
    let full = link_dir.join(name);
    if target.as_os_str().is_empty() || target.is_absolute() {
        return Err(format!("refusing escaping symlink at {}", full.display()));
    }
    let rel_dir = link_dir
        .strip_prefix(scope_root)
        .map_err(|_| format!("refusing symlink outside folder at {}", full.display()))?;
    let mut depth = 0usize;
    for comp in rel_dir.components() {
        if matches!(comp, Component::Normal(_)) {
            depth += 1;
        }
    }
    for comp in target.components() {
        match comp {
            Component::CurDir => {}
            Component::Normal(_) => depth += 1,
            Component::ParentDir => {
                if depth == 0 {
                    return Err(format!("refusing escaping symlink at {}", full.display()));
                }
                depth -= 1;
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err(format!("refusing escaping symlink at {}", full.display()));
            }
        }
    }
    if apply_chown {
        chownat(
            dir_fd,
            name,
            Some(rustix::thread::Uid::from_raw(uid)),
            Some(rustix::thread::Gid::from_raw(gid)),
            AtFlags::SYMLINK_NOFOLLOW,
        )
        .map_err(|e| format!("chown symlink {}: {e}", full.display()))?;
    }
    Ok(())
}

fn open_dir_nofollow<Fd: AsFd>(parent: Fd, path: &Path) -> Result<OwnedFd, String> {
    openat(
        parent,
        path,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW,
        Mode::empty(),
    )
    .map_err(|e| format!("open directory {}: {e}", path.display()))
}

fn read_dir_names(dir: &Path) -> Result<Vec<std::ffi::OsString>, String> {
    let entries = fs::read_dir(dir).map_err(|e| format!("read {}: {e}", dir.display()))?;
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| format!("read entry in {}: {e}", dir.display()))?;
        names.push(entry.file_name());
    }
    names.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
    Ok(names)
}

fn check_regular_file(st: &rustix::fs::Stat, path: &Path) -> Result<(), String> {
    let nlink = st.st_nlink;
    if nlink > 1 {
        return Err(format!(
            "refusing hard-linked file {} (nlink={nlink})",
            path.display()
        ));
    }
    Ok(())
}

fn set_dir_owner_mode(
    fd: &OwnedFd,
    mode: u32,
    uid: u32,
    gid: u32,
    apply_chown: bool,
) -> Result<(), String> {
    if apply_chown {
        fchown(
            fd,
            Some(rustix::thread::Uid::from_raw(uid)),
            Some(rustix::thread::Gid::from_raw(gid)),
        )
        .map_err(|e| format!("fchown directory: {e}"))?;
    }
    fchmod(fd, Mode::from_raw_mode(mode & 0o7777)).map_err(|e| format!("fchmod directory: {e}"))?;
    let _ = File::from(fd.as_fd().try_clone_to_owned().map_err(|e| e.to_string())?).sync_all();
    Ok(())
}

fn set_file_owner_mode(
    parent: &OwnedFd,
    name: &OsStr,
    mode: u32,
    uid: u32,
    gid: u32,
    apply_chown: bool,
) -> Result<(), String> {
    if apply_chown {
        chownat(
            parent,
            name,
            Some(rustix::thread::Uid::from_raw(uid)),
            Some(rustix::thread::Gid::from_raw(gid)),
            AtFlags::SYMLINK_NOFOLLOW,
        )
        .map_err(|e| format!("chown {}: {e}", name.to_string_lossy()))?;
    }
    chmodat(
        parent,
        name,
        Mode::from_raw_mode(mode & 0o777),
        AtFlags::empty(),
    )
    .map_err(|e| format!("chmod {}: {e}", name.to_string_lossy()))
}

#[cfg(test)]
mod tests {
    use std::{os::unix::fs::PermissionsExt, path::PathBuf};

    use uuid::Uuid;

    use super::*;
    use crate::{
        launcher::ids::{NATIVE_PROJECT_GID_MAX, NATIVE_PROJECT_GID_MIN},
        layout::DataLayout,
        projects::ProjectRegistry,
    };

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            Self(std::env::temp_dir().join(format!("d2d-migrate-test-{}", Uuid::now_v7())))
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let empty = self.0.join("agent/empty");
            if empty.exists() {
                let _ = fs::set_permissions(&empty, fs::Permissions::from_mode(0o700));
            }
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn native_ids() -> ResolvedIds {
        ResolvedIds {
            mode: IdentityMode::Native,
            d2d_uid: 998,
            d2d_gid: 998,
            agent_uid: 997,
            agent_gid: 997,
            sandbox_uid: 996,
            sandbox_gid: 996,
            script_uids: [995, 994, 993, 992],
            script_gids: [995, 994, 993, 992],
            project_gid_min: NATIVE_PROJECT_GID_MIN,
            project_gid_max: NATIVE_PROJECT_GID_MAX,
        }
    }

    fn mode(path: &Path) -> u32 {
        fs::metadata(path).unwrap().permissions().mode() & 0o7777
    }

    #[test]
    fn remaps_projects_db_gids_and_preserves_setgid_and_agent_modes() {
        let dir = TempDir::new();
        let layout = DataLayout::init(&dir.0, None).unwrap();
        let registry = ProjectRegistry::open(&layout, None).unwrap();
        let p1 = Uuid::now_v7();
        let p2 = Uuid::now_v7();
        let d1 = registry.ensure(p1).unwrap();
        let d2 = registry.ensure(p2).unwrap();
        assert_eq!(d1.gid, 20000);
        assert_eq!(d2.gid, 20001);

        let claude = layout.agent_bin_dir().join("claude");
        fs::write(&claude, "#!/bin/sh\n").unwrap();
        fs::set_permissions(&claude, fs::Permissions::from_mode(0o700)).unwrap();

        let data_file = d1.data.join("sample.parquet");
        fs::write(&data_file, "parquet").unwrap();
        fs::set_permissions(&data_file, fs::Permissions::from_mode(0o640)).unwrap();

        drop(registry);

        let reserved = 65536..=65536;
        remap_ownership_dir(
            &dir.0,
            &native_ids(),
            std::slice::from_ref(&reserved),
            false,
        )
        .unwrap();

        let reopened = ProjectRegistry::open(&layout, None).unwrap();
        assert_eq!(reopened.get(p1).unwrap().unwrap().gid, 65537);
        assert_eq!(reopened.get(p2).unwrap().unwrap().gid, 65538);

        assert_eq!(mode(&d1.data), 0o2750);
        assert_eq!(mode(&d1.work), 0o2770);
        assert_eq!(mode(&claude), 0o700);
        assert_eq!(mode(&data_file), 0o640);
        assert_eq!(mode(&layout.agent_empty_dir()), 0o550);
    }

    #[test]
    fn refuses_unmarked_directory_symlink_and_hardlink_escape() {
        let unmarked = TempDir::new();
        fs::create_dir_all(&unmarked.0).unwrap();
        fs::write(unmarked.0.join("other.txt"), "hi").unwrap();
        let err = remap_ownership_dir(&unmarked.0, &native_ids(), &[], false).unwrap_err();
        assert!(err.contains(MARKER), "{err}");

        let sym_dir = TempDir::new();
        let layout = DataLayout::init(&sym_dir.0, None).unwrap();
        // Relative symlink staying inside agent/home is preserved as a symlink without following.
        fs::write(layout.agent_home_dir().join("target.txt"), "ok").unwrap();
        std::os::unix::fs::symlink("target.txt", layout.agent_home_dir().join("local-link"))
            .unwrap();
        remap_ownership_dir(&sym_dir.0, &native_ids(), &[], false).unwrap();
        assert!(
            fs::symlink_metadata(layout.agent_home_dir().join("local-link"))
                .unwrap()
                .file_type()
                .is_symlink()
        );

        // Escaping symlinks (absolute or ../ out of folder) are refused.
        std::os::unix::fs::symlink("../escape", layout.agent_home_dir().join("rel-escape"))
            .unwrap();
        let rel_err = remap_ownership_dir(&sym_dir.0, &native_ids(), &[], false).unwrap_err();
        assert!(rel_err.contains("escaping symlink"), "{rel_err}");
        fs::remove_file(layout.agent_home_dir().join("rel-escape")).unwrap();

        std::os::unix::fs::symlink("/etc/passwd", layout.agent_home_dir().join("escape")).unwrap();
        let err = remap_ownership_dir(&sym_dir.0, &native_ids(), &[], false).unwrap_err();
        assert!(err.contains("escaping symlink"), "{err}");

        let link_dir = TempDir::new();
        let layout = DataLayout::init(&link_dir.0, None).unwrap();
        let a = layout.agent_home_dir().join("a");
        let b = layout.agent_home_dir().join("b");
        fs::write(&a, "secret").unwrap();
        fs::hard_link(&a, &b).unwrap();
        let err = remap_ownership_dir(&link_dir.0, &native_ids(), &[], false).unwrap_err();
        assert!(err.contains("hard-linked"), "{err}");
    }
}
