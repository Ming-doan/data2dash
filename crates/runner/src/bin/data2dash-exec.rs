//! Privileged helper binary (`data2dash-exec`) in 100% safe Rust.

use std::{
    env,
    ffi::OsStr,
    fs,
    os::unix::process::CommandExt,
    path::Path,
    process::{Command, ExitCode},
};

use data2dash_runner::{
    launcher::{
        ids::{
            AGENT_GID, AGENT_UID, D2D_GID, D2D_UID, PROJECT_GID_MAX, PROJECT_GID_MIN, SANDBOX_UID,
            SCRIPT_UID_MAX, SCRIPT_UID_MIN, is_env_key_allowed,
        },
        spec::{EXEC_SPEC_ENV, ExecRequest, FsLock},
    },
    layout::{MARKER, MARKER_TEXT},
};
use rustix::{
    fd::{AsFd, AsRawFd, OwnedFd},
    fs::{
        AtFlags, Dir, FileType, Mode, OFlags, Stat, chmodat, chownat, fchmod, fchown, fstat,
        mkdirat, openat, statat, unlinkat,
    },
    io::write as posix_write,
    process::{
        DumpableBehavior, Pid, Resource, Rlimit, Signal, chdir, getpgrp, getpid, getppid,
        getrlimit, getuid, kill_process_group, set_dumpable_behavior, setpgid, setrlimit, umask,
    },
    thread::{
        CapabilitySet, CapabilitySets, Gid, Uid, capabilities, clear_ambient_capability_set,
        set_capabilities, set_no_new_privs, set_thread_groups, set_thread_res_gid,
        set_thread_res_uid,
    },
};
use zeroize::Zeroizing;

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    if let Err(err) = dispatch(&args) {
        eprintln!("data2dash-exec: {err}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

fn dispatch(args: &[String]) -> Result<(), String> {
    match args {
        [cmd, rest @ ..] if cmd == "run" => {
            let mut same_user = false;
            let mut foreground = false;
            for flag in rest {
                match flag.as_str() {
                    "--same-user" => same_user = true,
                    "--foreground" => foreground = true,
                    _ => return Err(usage()),
                }
            }
            cmd_run(same_user, foreground)
        }
        [cmd, pid, sig] if cmd == "kill" => cmd_kill(pid, sig),
        [cmd, data_dir] if cmd == "init-layout" => cmd_init_layout(Path::new(data_dir)),
        [cmd, data_dir, project_uuid, project_gid] if cmd == "prepare-project" => {
            cmd_prepare_project(Path::new(data_dir), project_uuid, project_gid)
        }
        _ => Err(usage()),
    }
}

const TRUSTED_DATA_DIR: &str = "/var/lib/data2dash";

fn usage() -> String {
    "usage: data2dash-exec <run [--same-user] [--foreground] | kill <pid> <term|kill> | init-layout <dir> | prepare-project <dir> <uuid> <gid>>".to_owned()
}

fn cmd_run(same_user: bool, foreground: bool) -> Result<(), String> {
    let caller_uid = getuid().as_raw();
    let caps = capabilities(None).map_err(|e| format!("capget failed: {e}"))?;

    if same_user {
        if caller_uid != 0 && (!caps.permitted.is_empty() || !caps.effective.is_empty()) {
            return Err("--same-user is forbidden when capabilities are present".to_owned());
        }
    } else if caller_uid != D2D_UID {
        return Err(format!("caller UID must be {D2D_UID}"));
    }

    let raw_spec = Zeroizing::new(
        env::var(EXEC_SPEC_ENV).map_err(|_| format!("{EXEC_SPEC_ENV} is required"))?,
    );
    let spec: ExecRequest =
        serde_json::from_str(&raw_spec).map_err(|_| "invalid exec spec".to_owned())?;
    drop(raw_spec);

    if !same_user {
        match spec.uid {
            AGENT_UID => {
                if spec.gid != AGENT_GID {
                    return Err("invalid agent GID".to_owned());
                }
            }
            SANDBOX_UID => {
                if !(PROJECT_GID_MIN..=PROJECT_GID_MAX).contains(&spec.gid) {
                    return Err("invalid project GID".to_owned());
                }
            }
            uid if (SCRIPT_UID_MIN..=SCRIPT_UID_MAX).contains(&uid) => {
                if spec.gid != uid {
                    return Err("invalid script sandbox GID".to_owned());
                }
            }
            _ => return Err("unsupported target UID".to_owned()),
        }
    }

    for (key, _) in &spec.env {
        if !is_env_key_allowed(key) {
            return Err(format!("disallowed env key {key:?}"));
        }
    }

    if !foreground && getpgrp() != getpid() {
        setpgid(None, None).map_err(|e| format!("setpgid failed: {e}"))?;
    }

    apply_rlimits(&spec)?;
    umask(Mode::from_raw_mode(spec.umask & 0o777));

    if !same_user {
        set_thread_groups(&[]).map_err(|e| format!("setgroups failed: {e}"))?;
        let gid = Gid::from_raw(spec.gid);
        let uid = Uid::from_raw(spec.uid);
        set_thread_res_gid(gid, gid, gid).map_err(|e| format!("setresgid failed: {e}"))?;
        set_thread_res_uid(uid, uid, uid).map_err(|e| format!("setresuid failed: {e}"))?;
    }

    let _ = clear_ambient_capability_set();
    set_capabilities(
        None,
        CapabilitySets {
            effective: CapabilitySet::empty(),
            permitted: CapabilitySet::empty(),
            inheritable: CapabilitySet::empty(),
        },
    )
    .map_err(|e| format!("capset clear failed: {e}"))?;
    set_dumpable_behavior(DumpableBehavior::NotDumpable)
        .map_err(|e| format!("PR_SET_DUMPABLE failed: {e}"))?;
    set_no_new_privs(true).map_err(|e| format!("PR_SET_NO_NEW_PRIVS failed: {e}"))?;

    if (SCRIPT_UID_MIN..=SCRIPT_UID_MAX).contains(&spec.uid) || spec.fs_lock.is_some() {
        apply_fs_lock(&spec)?;
    }

    chdir(&spec.cwd).map_err(|e| format!("chdir {} failed: {e}", spec.cwd.display()))?;
    if !same_user {
        verify_no_leaked_fds()?;
    }

    let mut cmd = Command::new(&spec.program);
    cmd.args(&spec.args);
    cmd.env_clear();
    for (key, val) in &spec.env {
        cmd.env(key, val.as_str());
    }
    let err = cmd.exec();
    Err(format!("exec {} failed: {err}", spec.program.display()))
}

fn apply_rlimits(spec: &ExecRequest) -> Result<(), String> {
    set_capped_rlimit(Resource::Core, 0)?;
    set_capped_rlimit(Resource::Cpu, spec.cpu_seconds)?;
    if let Some(mem) = spec.memory_bytes {
        set_capped_rlimit(Resource::As, mem)?;
    }
    set_capped_rlimit(Resource::Nproc, spec.max_processes)?;
    set_capped_rlimit(Resource::Nofile, spec.max_open_files)?;
    if let Some(fsize) = spec.max_file_bytes {
        set_capped_rlimit(Resource::Fsize, fsize)?;
    }
    Ok(())
}

fn set_capped_rlimit(resource: Resource, requested: u64) -> Result<(), String> {
    let current = getrlimit(resource);
    let capped = current.maximum.map_or(requested, |max| requested.min(max));
    setrlimit(
        resource,
        Rlimit {
            current: Some(capped),
            maximum: Some(capped),
        },
    )
    .map_err(|e| format!("setrlimit({resource:?}, {capped}) failed: {e}"))
}

fn cmd_kill(pid_str: &str, sig_str: &str) -> Result<(), String> {
    let raw_pid: i32 = pid_str
        .parse()
        .map_err(|_| "pid must be a positive integer".to_owned())?;
    if raw_pid <= 1 {
        return Err("refusing to signal pid <= 1".to_owned());
    }
    let signal = match sig_str {
        "term" => Signal::TERM,
        "kill" => Signal::KILL,
        _ => return Err("signal must be term or kill".to_owned()),
    };

    let caller_uid = getuid().as_raw();
    let caller_ppid = getppid()
        .map(Pid::as_raw_nonzero)
        .map(|n| n.get())
        .unwrap_or(0);
    let caps = capabilities(None).map_err(|e| format!("capget failed: {e}"))?;

    let status_path = format!("/proc/{raw_pid}/status");
    let status = match fs::read_to_string(&status_path) {
        Ok(content) => content,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(format!("cannot read {status_path}: {err}")),
    };

    let (ppid, uids) = parse_proc_status(&status)?;
    if ppid != caller_ppid {
        return Err(format!(
            "refusing to signal pid {raw_pid}: parent {ppid} != caller {caller_ppid}"
        ));
    }

    if caller_uid == D2D_UID && (!caps.permitted.is_empty() || !caps.effective.is_empty()) {
        let valid_target = uids.iter().all(|&uid| {
            uid == AGENT_UID
                || uid == SANDBOX_UID
                || (SCRIPT_UID_MIN..=SCRIPT_UID_MAX).contains(&uid)
        });
        if !valid_target {
            return Err("refusing to signal process not owned by agent or sandbox".to_owned());
        }
    } else if caller_uid != 0 && (!caps.permitted.is_empty() || !caps.effective.is_empty()) {
        return Err("unsupported caller UID".to_owned());
    } else {
        let same_uid = uids.iter().all(|&uid| uid == caller_uid);
        if !same_uid {
            return Err("refusing to signal process with different UID".to_owned());
        }
    }

    let pid = Pid::from_raw(raw_pid).ok_or_else(|| "invalid pid".to_owned())?;
    match kill_process_group(pid, signal) {
        Ok(()) => Ok(()),
        Err(rustix::io::Errno::SRCH) => Ok(()),
        Err(err) => Err(format!("killpg({raw_pid}) failed: {err}")),
    }
}

fn parse_proc_status(status: &str) -> Result<(i32, [u32; 4]), String> {
    let mut ppid: Option<i32> = None;
    let mut uids: Option<[u32; 4]> = None;
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("PPid:") {
            ppid = rest.trim().parse().ok();
        } else if let Some(rest) = line.strip_prefix("Uid:") {
            let parsed: Vec<u32> = rest
                .split_whitespace()
                .filter_map(|part| part.parse().ok())
                .collect();
            if parsed.len() == 4 {
                uids = Some([parsed[0], parsed[1], parsed[2], parsed[3]]);
            }
        }
    }
    match (ppid, uids) {
        (Some(p), Some(u)) => Ok((p, u)),
        _ => Err("incomplete /proc/<pid>/status".to_owned()),
    }
}

fn cmd_init_layout(data_dir: &Path) -> Result<(), String> {
    require_d2d_caller()?;
    let d2d_uid = Uid::from_raw(D2D_UID);
    let d2d_gid = Gid::from_raw(D2D_GID);
    let agent_uid = Uid::from_raw(AGENT_UID);
    let agent_gid = Gid::from_raw(AGENT_GID);

    let root_fd = open_trusted_data_dir(data_dir)?;
    check_owned_fd(&root_fd, data_dir)?;
    fchown(&root_fd, Some(d2d_uid), Some(d2d_gid)).map_err(|e| format!("chown root: {e}"))?;
    fchmod(&root_fd, Mode::from_raw_mode(0o711)).map_err(|e| format!("chmod root: {e}"))?;
    mark_fd(&root_fd, d2d_uid, d2d_gid)?;

    for (name, mode) in [("secrets", 0o700), ("state", 0o700), ("projects", 0o711)] {
        let fd = ensure_subdir(&root_fd, name, mode, d2d_uid, d2d_gid, d2d_uid, d2d_gid)?;
        drop(fd);
    }

    // agent/ is d2d:agent 0750 so agent can traverse it without replacing empty/ or planting symlinks.
    let agent_fd = ensure_subdir(
        &root_fd, "agent", 0o750, d2d_uid, agent_gid, d2d_uid, d2d_gid,
    )?;
    for name in ["bin", "home", "tmp"] {
        let child = ensure_subdir(
            &agent_fd, name, 0o700, agent_uid, agent_gid, d2d_uid, d2d_gid,
        )?;
        drop(child);
    }
    let mcp_fd = ensure_subdir(
        &agent_fd, "mcp", 0o750, d2d_uid, agent_gid, d2d_uid, d2d_gid,
    )?;
    set_thread_res_gid(None, Some(agent_gid), None)
        .map_err(|e| format!("set egid {AGENT_GID}: {e}"))?;
    let mcp_chmod = fchmod(&mcp_fd, Mode::from_raw_mode(0o2750));
    let mcp_restore = set_thread_res_gid(None, Some(d2d_gid), None);
    mcp_chmod.map_err(|e| format!("set group bit on agent/mcp: {e}"))?;
    mcp_restore.map_err(|e| format!("restore egid: {e}"))?;
    drop(mcp_fd);
    let empty_fd = ensure_subdir(
        &agent_fd, "empty", 0o550, d2d_uid, agent_gid, d2d_uid, d2d_gid,
    )?;
    drop(empty_fd);
    Ok(())
}

fn cmd_prepare_project(data_dir: &Path, project_uuid: &str, gid_str: &str) -> Result<(), String> {
    require_d2d_caller()?;
    let root_fd = open_trusted_data_dir(data_dir)?;
    let root_st = fstat(&root_fd).map_err(|e| format!("fstat {}: {e}", data_dir.display()))?;
    if root_st.st_uid != D2D_UID {
        return Err(format!(
            "{} is owned by uid {}, expected {D2D_UID}",
            data_dir.display(),
            root_st.st_uid
        ));
    }
    match statat(&root_fd, MARKER, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(st) if FileType::from_raw_mode(st.st_mode) != FileType::RegularFile => {
            return Err(format!(
                "{MARKER} inside {} is not a regular file",
                data_dir.display()
            ));
        }
        Ok(_) | Err(rustix::io::Errno::NOENT) => {}
        Err(e) => return Err(format!("statat {MARKER}: {e}")),
    }

    let uuid = uuid::Uuid::parse_str(project_uuid)
        .map_err(|_| "invalid project UUID".to_owned())?
        .to_string();
    let gid_raw: u32 = gid_str
        .parse()
        .map_err(|_| "invalid project GID".to_owned())?;
    if !(PROJECT_GID_MIN..=PROJECT_GID_MAX).contains(&gid_raw) {
        return Err(format!(
            "project GID {gid_raw} outside {PROJECT_GID_MIN}..={PROJECT_GID_MAX}"
        ));
    }

    let d2d_uid = Uid::from_raw(D2D_UID);
    let d2d_gid = Gid::from_raw(D2D_GID);
    let proj_gid = Gid::from_raw(gid_raw);

    let projects_fd = ensure_subdir(
        &root_fd, "projects", 0o711, d2d_uid, d2d_gid, d2d_uid, d2d_gid,
    )?;
    let proj_fd = ensure_subdir(
        &projects_fd,
        &uuid,
        0o750,
        d2d_uid,
        proj_gid,
        d2d_uid,
        d2d_gid,
    )?;
    // Setgid on both: what the runner writes in `data/` belongs to the project, so that its
    // sandbox user can read it.
    let data_fd = ensure_subdir(&proj_fd, "data", 0o750, d2d_uid, proj_gid, d2d_uid, d2d_gid)?;
    let work_fd = ensure_subdir(&proj_fd, "work", 0o770, d2d_uid, proj_gid, d2d_uid, d2d_gid)?;
    // Match effective GID to proj_gid so Linux fchmod preserves S_ISGID without CAP_FSETID.
    set_thread_res_gid(None, Some(proj_gid), None)
        .map_err(|e| format!("set egid {gid_raw}: {e}"))?;
    let chmod_res = fchmod(&data_fd, Mode::from_raw_mode(0o2750))
        .and_then(|()| fchmod(&work_fd, Mode::from_raw_mode(0o2770)));
    let restore_res = set_thread_res_gid(None, Some(d2d_gid), None);
    chmod_res.map_err(|e| format!("set the group bit of data and work: {e}"))?;
    restore_res.map_err(|e| format!("restore egid: {e}"))?;

    Ok(())
}

fn require_d2d_caller() -> Result<(), String> {
    let caller_uid = getuid().as_raw();
    if caller_uid != D2D_UID {
        return Err(format!("caller UID must be {D2D_UID}"));
    }
    Ok(())
}

fn open_trusted_data_dir(data_dir: &Path) -> Result<OwnedFd, String> {
    if data_dir.as_os_str() != OsStr::new(TRUSTED_DATA_DIR) {
        return Err(format!(
            "refusing untrusted data dir {}: only {TRUSTED_DATA_DIR} is allowed",
            data_dir.display()
        ));
    }
    open_trusted_dir_checked(Path::new("/"), &["var", "lib", "data2dash"])
}

fn open_trusted_dir_checked(root_path: &Path, components: &[&str]) -> Result<OwnedFd, String> {
    let mut cur = openat(
        rustix::fs::CWD,
        root_path,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|e| format!("open {} failed: {e}", root_path.display()))?;
    let root_st = fstat(&cur).map_err(|e| format!("fstat {} failed: {e}", root_path.display()))?;
    verify_trusted_parent_stat(&root_st, &root_path.display().to_string())?;

    let (leaf, parents) = components
        .split_last()
        .ok_or_else(|| "missing target leaf directory".to_owned())?;

    let mut walked = root_path.to_path_buf();
    for &comp in parents {
        walked.push(comp);
        cur = openat(
            &cur,
            comp,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|e| format!("open {} failed: {e}", walked.display()))?;
        let st = fstat(&cur).map_err(|e| format!("fstat {} failed: {e}", walked.display()))?;
        verify_trusted_parent_stat(&st, &walked.display().to_string())?;
    }

    walked.push(leaf);
    openat(
        &cur,
        *leaf,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|e| format!("open {} failed: {e}", walked.display()))
}

fn verify_trusted_parent_stat(st: &Stat, name: &str) -> Result<(), String> {
    if FileType::from_raw_mode(st.st_mode) != FileType::Directory {
        return Err(format!("{name} is not a directory"));
    }
    if st.st_uid != 0 {
        return Err(format!(
            "{name} is owned by uid {}, expected root (0)",
            st.st_uid
        ));
    }
    if (st.st_mode & 0o002) != 0 {
        return Err(format!(
            "{name} is world-writable (mode {:04o})",
            st.st_mode & 0o7777
        ));
    }
    if (st.st_mode & 0o020) != 0 && st.st_gid != 0 {
        return Err(format!(
            "{name} is writable by non-root gid {} (mode {:04o})",
            st.st_gid,
            st.st_mode & 0o7777
        ));
    }
    Ok(())
}

fn check_owned_fd(root_fd: &OwnedFd, display_path: &Path) -> Result<(), String> {
    match statat(root_fd, MARKER, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(st) if FileType::from_raw_mode(st.st_mode) == FileType::RegularFile => return Ok(()),
        Ok(_) => {
            return Err(format!(
                "{} inside {} is not a regular file",
                MARKER,
                display_path.display()
            ));
        }
        Err(rustix::io::Errno::NOENT) => {}
        Err(e) => return Err(format!("statat {MARKER} failed: {e}")),
    }

    let scan_fd = openat(
        root_fd,
        ".",
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|e| format!("reopen {} failed: {e}", display_path.display()))?;
    let mut dir = Dir::read_from(&scan_fd)
        .map_err(|e| format!("read {} failed: {e}", display_path.display()))?;
    for entry in &mut dir {
        let entry = entry.map_err(|e| format!("scan {} failed: {e}", display_path.display()))?;
        let name = entry.file_name().to_bytes();
        if name != b"." && name != b".." {
            return Err(format!(
                "{} has files that do not belong to a Data2Dash runner. Nothing was changed. Use a new or empty folder",
                display_path.display()
            ));
        }
    }
    Ok(())
}

fn mark_fd(root_fd: &OwnedFd, d2d_uid: Uid, d2d_gid: Gid) -> Result<(), String> {
    match openat(
        root_fd,
        MARKER,
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::from_raw_mode(0o644),
    ) {
        Ok(fd) => {
            let mut written = 0usize;
            let bytes = MARKER_TEXT.as_bytes();
            while written < bytes.len() {
                let n = posix_write(&fd, &bytes[written..])
                    .map_err(|e| format!("write {MARKER}: {e}"))?;
                if n == 0 {
                    return Err(format!("short write to {MARKER}"));
                }
                written += n;
            }
            fchown(&fd, Some(d2d_uid), Some(d2d_gid))
                .map_err(|e| format!("fchown {MARKER}: {e}"))?;
            fchmod(&fd, Mode::from_raw_mode(0o644)).map_err(|e| format!("fchmod {MARKER}: {e}"))?;
            Ok(())
        }
        Err(rustix::io::Errno::EXIST) => {
            let st = statat(root_fd, MARKER, AtFlags::SYMLINK_NOFOLLOW)
                .map_err(|e| format!("statat {MARKER}: {e}"))?;
            if FileType::from_raw_mode(st.st_mode) != FileType::RegularFile {
                return Err(format!("{MARKER} is not a regular file"));
            }
            Ok(())
        }
        Err(e) => Err(format!("create {MARKER}: {e}")),
    }
}

fn ensure_subdir<Fd: AsFd>(
    parent: Fd,
    name: &str,
    mode: u32,
    uid: Uid,
    gid: Gid,
    d2d_uid: Uid,
    d2d_gid: Gid,
) -> Result<OwnedFd, String> {
    let parent_st = fstat(&parent).map_err(|e| format!("fstat parent of {name}: {e}"))?;

    let fd = match open_dir_nofollow(&parent, Path::new(name)) {
        Ok(fd) => fd,
        Err(rustix::io::Errno::NOENT) => {
            match mkdirat(&parent, name, Mode::from_raw_mode(mode & 0o777)) {
                Ok(()) | Err(rustix::io::Errno::EXIST) => {}
                Err(e) => return Err(format!("mkdirat {name}: {e}")),
            }
            open_dir_nofollow(&parent, Path::new(name))
                .map_err(|e| format!("openat {name}: {e}"))?
        }
        Err(rustix::io::Errno::LOOP | rustix::io::Errno::NOTDIR) => {
            let st = statat(&parent, name, AtFlags::SYMLINK_NOFOLLOW)
                .map_err(|e| format!("statat {name}: {e}"))?;
            if FileType::from_raw_mode(st.st_mode) == FileType::Symlink {
                unlinkat(&parent, name, AtFlags::empty())
                    .map_err(|e| format!("unlinkat symlink {name}: {e}"))?;
                mkdirat(&parent, name, Mode::from_raw_mode(mode & 0o777))
                    .map_err(|e| format!("mkdirat {name}: {e}"))?;
                open_dir_nofollow(&parent, Path::new(name))
                    .map_err(|e| format!("openat {name}: {e}"))?
            } else {
                return Err(format!("{name} exists and is not a directory"));
            }
        }
        Err(rustix::io::Errno::ACCESS) => {
            reclaim_locked_dir(&parent, name, &parent_st, d2d_uid, d2d_gid, || {})?
        }
        Err(e) => return Err(format!("openat {name}: {e}")),
    };

    let child_st = fstat(&fd).map_err(|e| format!("fstat {name}: {e}"))?;
    if child_st.st_dev != parent_st.st_dev {
        return Err(format!("{name} crosses a filesystem mount boundary"));
    }

    fchown(&fd, Some(d2d_uid), Some(d2d_gid)).map_err(|e| format!("fchown {name}: {e}"))?;
    fchmod(&fd, Mode::from_raw_mode(mode)).map_err(|e| format!("fchmod {name}: {e}"))?;
    fchown(&fd, Some(uid), Some(gid)).map_err(|e| format!("fchown {name}: {e}"))?;
    Ok(fd)
}

fn open_dir_nofollow<Fd: AsFd>(parent: Fd, path: &Path) -> Result<OwnedFd, rustix::io::Errno> {
    openat(
        parent,
        path,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
}

fn reclaim_locked_dir<Fd: AsFd>(
    parent: Fd,
    name: &str,
    parent_st: &Stat,
    d2d_uid: Uid,
    d2d_gid: Gid,
    after_pin: impl FnOnce(),
) -> Result<OwnedFd, String> {
    // Pin with O_PATH and perform all subsequent operations on that descriptor only.
    let path_fd = openat(
        &parent,
        name,
        OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|e| format!("openat(O_PATH) {name}: {e}"))?;
    let before_st = fstat(&path_fd).map_err(|e| format!("fstat {name}: {e}"))?;
    if FileType::from_raw_mode(before_st.st_mode) != FileType::Directory {
        return Err(format!("{name} exists and is not a directory"));
    }
    if before_st.st_dev != parent_st.st_dev {
        return Err(format!("{name} crosses a filesystem mount boundary"));
    }
    after_pin();
    chownat(
        &path_fd,
        "",
        Some(d2d_uid),
        Some(d2d_gid),
        AtFlags::EMPTY_PATH,
    )
    .map_err(|e| format!("chownat {name}: {e}"))?;
    let proc_fd_path = format!("/proc/self/fd/{}", path_fd.as_raw_fd());
    if (before_st.st_mode & 0o700) != 0o700 {
        chmodat(
            rustix::fs::CWD,
            &proc_fd_path,
            Mode::from_raw_mode(0o700),
            AtFlags::empty(),
        )
        .map_err(|e| format!("chmodat {name}: {e}"))?;
    }
    let fd = openat(
        rustix::fs::CWD,
        &proc_fd_path,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|e| format!("openat {name}: {e}"))?;
    let after_st = fstat(&fd).map_err(|e| format!("fstat {name}: {e}"))?;
    if FileType::from_raw_mode(after_st.st_mode) != FileType::Directory {
        return Err(format!("{name} exists and is not a directory"));
    }
    if after_st.st_dev != before_st.st_dev || after_st.st_ino != before_st.st_ino {
        return Err(format!("{name} changed during permission reclaim"));
    }
    Ok(fd)
}

fn verify_no_leaked_fds() -> Result<(), String> {
    let Ok(entries) = fs::read_dir("/proc/self/fd") else {
        return Ok(());
    };
    for entry in entries.flatten() {
        let Ok(fd_num) = entry.file_name().to_string_lossy().parse::<i32>() else {
            continue;
        };
        if fd_num < 3 {
            continue;
        }
        let Ok(info) = fs::read_to_string(format!("/proc/self/fdinfo/{fd_num}")) else {
            continue;
        };
        if fdinfo_is_non_cloexec(&info) {
            return Err(format!(
                "refusing to exec with inherited non-cloexec fd {fd_num}"
            ));
        }
    }
    Ok(())
}

fn fdinfo_is_non_cloexec(info: &str) -> bool {
    let cloexec_bit = OFlags::CLOEXEC.bits();
    for line in info.lines() {
        if let Some(oct) = line.strip_prefix("flags:")
            && let Ok(flags) = u32::from_str_radix(oct.trim(), 8)
        {
            return (flags & cloexec_bit) == 0;
        }
    }
    false
}

#[cfg(target_os = "linux")]
fn apply_fs_lock(spec: &ExecRequest) -> Result<(), String> {
    use std::path::PathBuf;

    use landlock::{
        ABI, Access, AccessFs, AccessNet, PathBeneath, PathFd, Ruleset, RulesetAttr,
        RulesetCreatedAttr, RulesetStatus, path_beneath_rules,
    };

    let fs_lock = spec.fs_lock.as_ref().cloned().unwrap_or_else(|| FsLock {
        read_only: vec![spec.program.clone(), spec.cwd.clone()],
        require_landlock: false,
    });

    let abi = ABI::V5;
    let own_proc = PathBuf::from(format!("/proc/{}", getpid().as_raw_nonzero().get()));
    let runtime_ro = [
        "/lib",
        "/lib64",
        "/usr/lib",
        "/usr/lib64",
        "/etc/ld.so.cache",
        "/proc/meminfo",
        "/proc/sys/kernel/osrelease",
        "/sys/devices/system/cpu",
        "/sys/fs/cgroup",
        "/dev/urandom",
        "/dev/zero",
    ];

    let mut ro_paths: Vec<PathBuf> = runtime_ro
        .iter()
        .map(PathBuf::from)
        .filter(|p| p.exists())
        .collect();
    if own_proc.exists() {
        ro_paths.push(own_proc);
    }
    for p in &fs_lock.read_only {
        if p.exists() {
            ro_paths.push(p.clone());
        }
    }

    let mut created = Ruleset::default()
        .handle_access(AccessFs::from_all(abi))
        .map_err(|e| format!("landlock fs handle failed: {e}"))?
        .handle_access(AccessNet::from_all(abi))
        .map_err(|e| format!("landlock net handle failed: {e}"))?
        .create()
        .map_err(|e| format!("landlock create failed: {e}"))?;

    created = created
        .add_rules(path_beneath_rules(&ro_paths, AccessFs::from_read(abi)))
        .map_err(|e| format!("landlock ro rules failed: {e}"))?;

    if Path::new("/dev/null").exists()
        && let Ok(fd) = PathFd::new("/dev/null")
    {
        created = created
            .add_rule(PathBeneath::new(
                fd,
                AccessFs::ReadFile | AccessFs::WriteFile,
            ))
            .map_err(|e| format!("landlock /dev/null rule failed: {e}"))?;
    }

    let status = created
        .restrict_self()
        .map_err(|e| format!("landlock restrict_self failed: {e}"))?;
    if fs_lock.require_landlock && status.ruleset == RulesetStatus::NotEnforced {
        return Err(
            "Landlock is required by D2D_REQUIRE_LANDLOCK but not supported by kernel".to_owned(),
        );
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn apply_fs_lock(_spec: &ExecRequest) -> Result<(), String> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn zeroed_stat(mode: u32, uid: u32, gid: u32) -> Stat {
        let mut st = fstat(std::io::stdout()).expect("fstat stdout");
        st.st_mode = mode;
        st.st_uid = uid;
        st.st_gid = gid;
        st
    }

    #[test]
    fn open_trusted_data_dir_rejects_non_canonical_paths() {
        for bad in [
            "/usr/local/sbin",
            "/data",
            "/folder",
            "data2dash",
            "/var/lib/../lib/data2dash",
            "/var/lib/data2dash/..",
            "/var/lib/data2dash/",
            "",
        ] {
            let err = open_trusted_data_dir(Path::new(bad)).unwrap_err();
            assert!(
                err.contains("refusing untrusted data dir"),
                "for {bad}: {err}"
            );
        }
    }

    #[test]
    fn verify_trusted_parent_stat_checks_uid_and_writable_bits() {
        let dir_mode = 0o040755;
        assert!(verify_trusted_parent_stat(&zeroed_stat(dir_mode, 0, 0), "/var").is_ok());
        assert!(verify_trusted_parent_stat(&zeroed_stat(0o040775, 0, 0), "/var").is_ok());
        assert!(verify_trusted_parent_stat(&zeroed_stat(dir_mode, 1000, 0), "/var").is_err());
        assert!(verify_trusted_parent_stat(&zeroed_stat(0o040777, 0, 0), "/var").is_err());
        assert!(verify_trusted_parent_stat(&zeroed_stat(0o040775, 0, 100), "/var").is_err());
        assert!(verify_trusted_parent_stat(&zeroed_stat(0o100755, 0, 0), "/var").is_err());
    }

    #[test]
    fn check_owned_fd_and_mark_fd_reject_foreign_and_symlink_markers() {
        let tmp = env::temp_dir().join(format!("d2d-exec-test-{}", uuid::Uuid::now_v7()));
        fs::create_dir_all(&tmp).unwrap();
        let fd = open_dir_nofollow(rustix::fs::CWD, &tmp).unwrap();
        assert!(check_owned_fd(&fd, &tmp).is_ok());

        let uid = Uid::from_raw(rustix::process::getuid().as_raw());
        let gid = Gid::from_raw(rustix::process::getgid().as_raw());
        mark_fd(&fd, uid, gid).unwrap();
        assert!(check_owned_fd(&fd, &tmp).is_ok());

        // Existing marker metadata and mode are preserved (e.g. Docker host bind-mount metadata).
        fs::write(tmp.join(MARKER), b"installation=test-id\n").unwrap();
        mark_fd(&fd, uid, gid).unwrap();
        assert_eq!(
            fs::read_to_string(tmp.join(MARKER)).unwrap(),
            "installation=test-id\n"
        );

        fs::remove_file(tmp.join(MARKER)).unwrap();
        symlink("/etc/passwd", tmp.join(MARKER)).unwrap();
        assert!(check_owned_fd(&fd, &tmp).is_err());
        assert!(mark_fd(&fd, uid, gid).is_err());

        fs::remove_file(tmp.join(MARKER)).unwrap();
        fs::write(tmp.join("foreign.txt"), b"x").unwrap();
        assert!(check_owned_fd(&fd, &tmp).is_err());

        drop(fd);
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn ensure_subdir_unlinks_symlink_and_open_trusted_dir_rejects_symlink_step() {
        let tmp = env::temp_dir().join(format!("d2d-exec-dir-{}", uuid::Uuid::now_v7()));
        let victim = tmp.join("victim");
        fs::create_dir_all(&victim).unwrap();
        let parent_fd = open_dir_nofollow(rustix::fs::CWD, &tmp).unwrap();

        symlink(&victim, tmp.join("projects")).unwrap();
        let uid = Uid::from_raw(rustix::process::getuid().as_raw());
        let gid = Gid::from_raw(rustix::process::getgid().as_raw());
        let sub_fd = ensure_subdir(&parent_fd, "projects", 0o711, uid, gid, uid, gid).unwrap();
        drop(sub_fd);
        assert!(fs::symlink_metadata(tmp.join("projects")).unwrap().is_dir());

        symlink(&victim, tmp.join("link-leaf")).unwrap();
        if rustix::process::getuid().as_raw() == 0 {
            assert!(open_trusted_dir_checked(&tmp, &["link-leaf"]).is_err());
        }

        drop(parent_fd);
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn reclaim_locked_dir_does_not_follow_swapped_symlink() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = env::temp_dir().join(format!("d2d-exec-reclaim-{}", uuid::Uuid::now_v7()));
        let locked = tmp.join("locked");
        let moved = tmp.join("moved");
        let victim = tmp.join("victim");
        fs::create_dir_all(&locked).unwrap();
        fs::write(&victim, b"keep").unwrap();
        fs::set_permissions(&victim, fs::Permissions::from_mode(0o600)).unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();

        let parent_fd = open_dir_nofollow(rustix::fs::CWD, &tmp).unwrap();
        let parent_st = fstat(&parent_fd).unwrap();
        let uid = Uid::from_raw(rustix::process::getuid().as_raw());
        let gid = Gid::from_raw(rustix::process::getgid().as_raw());

        let fd = reclaim_locked_dir(&parent_fd, "locked", &parent_st, uid, gid, || {
            fs::rename(&locked, &moved).unwrap();
            symlink(&victim, &locked).unwrap();
        })
        .unwrap();
        drop(fd);

        let victim_mode = fs::symlink_metadata(&victim).unwrap().permissions().mode() & 0o777;
        assert_eq!(victim_mode, 0o600);
        let moved_mode = fs::symlink_metadata(&moved).unwrap().permissions().mode() & 0o777;
        assert_eq!(moved_mode, 0o700);
        assert!(
            fs::symlink_metadata(&locked)
                .unwrap()
                .file_type()
                .is_symlink()
        );

        drop(parent_fd);
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn fdinfo_is_non_cloexec_distinguishes_cloexec_and_leaked_fds() {
        use std::os::fd::AsRawFd;
        let f = fs::File::open("/dev/null").unwrap();
        let info = fs::read_to_string(format!("/proc/self/fdinfo/{}", f.as_raw_fd())).unwrap();
        assert!(!fdinfo_is_non_cloexec(&info));
        assert!(fdinfo_is_non_cloexec(
            "pos:\t0\nflags:\t0100002\nmnt_id:\t27\n"
        ));
        assert!(!fdinfo_is_non_cloexec(
            "pos:\t0\nflags:\t02100000\nmnt_id:\t26\n"
        ));
    }
}
