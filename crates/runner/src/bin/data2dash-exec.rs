//! Privileged helper binary (`data2dash-exec`) in 100% safe Rust.

use std::{
    env, fs,
    os::unix::process::CommandExt,
    path::Path,
    process::{Command, ExitCode},
};

use data2dash_runner::{
    launcher::{
        ids::{ResolvedIds, is_env_key_allowed, is_gid_used, read_host_used_gids},
        spec::{EXEC_SPEC_ENV, ExecRequest, FsLock},
    },
    layout::{check_owned, mark},
};
use rustix::{
    fd::{AsFd, OwnedFd},
    fs::{
        AtFlags, FileType, Mode, OFlags, chmodat, chownat, fchmod, fchown, mkdirat, openat, statat,
        unlinkat,
    },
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

fn usage() -> String {
    "usage: data2dash-exec <run [--same-user] [--foreground] | kill <pid> <term|kill> | init-layout <dir> | prepare-project <dir> <uuid> <gid>>".to_owned()
}

fn cmd_run(same_user: bool, foreground: bool) -> Result<(), String> {
    let caller_uid = getuid().as_raw();
    let caps = capabilities(None).map_err(|e| format!("capget failed: {e}"))?;

    let ids = if same_user {
        if caller_uid != 0 && (!caps.permitted.is_empty() || !caps.effective.is_empty()) {
            return Err("--same-user is forbidden when capabilities are present".to_owned());
        }
        None
    } else {
        let ids = ResolvedIds::resolve().map_err(|e| e.to_string())?;
        if caller_uid != ids.d2d_uid {
            return Err(format!("caller UID must be {}", ids.d2d_uid));
        }
        Some(ids)
    };

    let raw_spec = Zeroizing::new(
        env::var(EXEC_SPEC_ENV).map_err(|_| format!("{EXEC_SPEC_ENV} is required"))?,
    );
    let spec: ExecRequest =
        serde_json::from_str(&raw_spec).map_err(|_| "invalid exec spec".to_owned())?;
    drop(raw_spec);

    if let Some(ids) = ids {
        match spec.uid {
            uid if uid == ids.agent_uid => {
                if spec.gid != ids.agent_gid {
                    return Err("invalid agent GID".to_owned());
                }
            }
            uid if uid == ids.sandbox_uid => {
                if !ids.is_valid_project_gid(spec.gid) {
                    return Err("invalid project GID".to_owned());
                }
                let used = read_host_used_gids().map_err(|e| e.to_string())?;
                if is_gid_used(spec.gid, &used) {
                    return Err(format!(
                        "project GID {} collides with a host group",
                        spec.gid
                    ));
                }
            }
            uid if ids.is_script_uid(uid) => {
                if !ids.is_valid_script_pair(uid, spec.gid) {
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

    let is_script = ids.is_some_and(|ids| ids.is_script_uid(spec.uid));
    if is_script || spec.fs_lock.is_some() {
        apply_fs_lock(&spec)?;
    }

    chdir(&spec.cwd).map_err(|e| format!("chdir {} failed: {e}", spec.cwd.display()))?;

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

    if caller_uid != 0 && (!caps.permitted.is_empty() || !caps.effective.is_empty()) {
        let ids = ResolvedIds::resolve().map_err(|e| e.to_string())?;
        if caller_uid != ids.d2d_uid {
            return Err("unsupported caller UID".to_owned());
        }
        let valid_target = uids
            .iter()
            .all(|&uid| uid == ids.agent_uid || uid == ids.sandbox_uid || ids.is_script_uid(uid));
        if !valid_target {
            return Err("refusing to signal process not owned by agent or sandbox".to_owned());
        }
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
    let ids = require_d2d_caller()?;
    let d2d_uid = Uid::from_raw(ids.d2d_uid);
    let d2d_gid = Gid::from_raw(ids.d2d_gid);
    let agent_uid = Uid::from_raw(ids.agent_uid);
    let agent_gid = Gid::from_raw(ids.agent_gid);

    check_owned(data_dir).map_err(|e| e.to_string())?;
    if !data_dir.exists() {
        fs::create_dir_all(data_dir)
            .map_err(|e| format!("create {} failed: {e}", data_dir.display()))?;
    }
    let root_fd = open_dir_nofollow(rustix::fs::CWD, data_dir)?;
    fchown(&root_fd, Some(d2d_uid), Some(d2d_gid)).map_err(|e| format!("chown root: {e}"))?;
    fchmod(&root_fd, Mode::from_raw_mode(0o711)).map_err(|e| format!("chmod root: {e}"))?;
    mark(data_dir).map_err(|e| e.to_string())?;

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
    let empty_fd = ensure_subdir(
        &agent_fd, "empty", 0o550, d2d_uid, agent_gid, d2d_uid, d2d_gid,
    )?;
    drop(empty_fd);
    Ok(())
}

fn cmd_prepare_project(data_dir: &Path, project_uuid: &str, gid_str: &str) -> Result<(), String> {
    let ids = require_d2d_caller()?;
    let uuid = uuid::Uuid::parse_str(project_uuid)
        .map_err(|_| "invalid project UUID".to_owned())?
        .to_string();
    let gid_raw: u32 = gid_str
        .parse()
        .map_err(|_| "invalid project GID".to_owned())?;
    if !ids.is_valid_project_gid(gid_raw) {
        return Err(format!(
            "project GID {gid_raw} outside {}..={}",
            ids.project_gid_min, ids.project_gid_max
        ));
    }
    let used = read_host_used_gids().map_err(|e| e.to_string())?;
    if is_gid_used(gid_raw, &used) {
        return Err(format!("project GID {gid_raw} collides with a host group"));
    }

    let d2d_uid = Uid::from_raw(ids.d2d_uid);
    let d2d_gid = Gid::from_raw(ids.d2d_gid);
    let proj_gid = Gid::from_raw(gid_raw);

    let root_fd = open_dir_nofollow(rustix::fs::CWD, data_dir)?;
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

fn require_d2d_caller() -> Result<ResolvedIds, String> {
    let ids = ResolvedIds::resolve().map_err(|e| e.to_string())?;
    let caller_uid = getuid().as_raw();
    if caller_uid != ids.d2d_uid {
        return Err(format!("caller UID must be {}", ids.d2d_uid));
    }
    Ok(ids)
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
    match mkdirat(&parent, name, Mode::from_raw_mode(mode & 0o777)) {
        Ok(()) => {}
        Err(rustix::io::Errno::EXIST) => {
            let st = statat(&parent, name, AtFlags::SYMLINK_NOFOLLOW)
                .map_err(|e| format!("statat {name}: {e}"))?;
            match FileType::from_raw_mode(st.st_mode) {
                FileType::Directory => {
                    // Reclaim ownership first in case mode is 0000/0700 under another UID.
                    chownat(
                        &parent,
                        name,
                        Some(d2d_uid),
                        Some(d2d_gid),
                        AtFlags::SYMLINK_NOFOLLOW,
                    )
                    .map_err(|e| format!("chownat {name}: {e}"))?;
                    if (st.st_mode & 0o700) != 0o700 {
                        chmodat(&parent, name, Mode::from_raw_mode(0o700), AtFlags::empty())
                            .map_err(|e| format!("chmodat {name}: {e}"))?;
                    }
                }
                FileType::Symlink => {
                    unlinkat(&parent, name, AtFlags::empty())
                        .map_err(|e| format!("unlinkat symlink {name}: {e}"))?;
                    mkdirat(&parent, name, Mode::from_raw_mode(mode & 0o777))
                        .map_err(|e| format!("mkdirat {name}: {e}"))?;
                }
                _ => return Err(format!("{name} exists and is not a directory")),
            }
        }
        Err(e) => return Err(format!("mkdirat {name}: {e}")),
    }
    let fd = open_dir_nofollow(parent, Path::new(name))?;
    fchmod(&fd, Mode::from_raw_mode(mode)).map_err(|e| format!("fchmod {name}: {e}"))?;
    fchown(&fd, Some(uid), Some(gid)).map_err(|e| format!("fchown {name}: {e}"))?;
    Ok(fd)
}

fn open_dir_nofollow<Fd: AsFd>(parent: Fd, path: &Path) -> Result<OwnedFd, String> {
    openat(
        parent,
        path,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW,
        Mode::empty(),
    )
    .map_err(|e| format!("openat {}: {e}", path.display()))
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
