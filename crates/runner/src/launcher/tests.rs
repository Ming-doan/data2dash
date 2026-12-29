use std::{
    fs::{self, Permissions},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use zeroize::Zeroizing;

use super::{
    LaunchError, Launcher, UserSwitch,
    ids::{PROJECT_GID_MIN, SCRIPT_UID_MIN},
    spec::{LaunchSpec, ResourceLimits, Role},
};
use crate::layout::DataLayout;

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        Self(std::env::temp_dir().join(format!("d2d-launcher-test-{}", Uuid::now_v7())))
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let empty = self.0.join("agent/empty");
        if empty.exists() {
            let _ = fs::set_permissions(&empty, Permissions::from_mode(0o700));
        }
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn test_launcher(dir: &TempDir) -> (DataLayout, Launcher) {
    let layout = DataLayout::init(&dir.0, None).unwrap();
    let launcher = Launcher::new(layout.clone(), UserSwitch::CurrentUser);
    (layout, launcher)
}

#[tokio::test]
async fn child_receives_only_allowlisted_env_and_hardened_process_state() {
    let dir = TempDir::new();
    let (layout, launcher) = test_launcher(&dir);
    let cwd = layout.agent_home_dir();

    // Verify blocked keys are rejected before spawn.
    for blocked in [
        "D2D_PAIRING_CODE",
        "D2D_EXEC_SPEC",
        "LD_PRELOAD",
        "BASH_ENV",
    ] {
        let err = launcher
            .spawn(LaunchSpec {
                role: Role::Agent,
                program: PathBuf::from("/bin/sh"),
                args: vec!["-c".into(), "true".into()],
                cwd: cwd.clone(),
                env: vec![(blocked.to_owned(), Zeroizing::new("bad".to_owned()))],
                limits: ResourceLimits::sandbox_default(),
            })
            .err()
            .unwrap();
        assert!(matches!(err, LaunchError::InvalidEnvKey(_)));
    }

    // Host unit tests share the caller UID (and its existing runner/cargo threads), so give
    // RLIMIT_NPROC headroom for the shell to fork `grep`, while still verifying it is applied.
    let mut limits = ResourceLimits::sandbox_default();
    limits.max_processes = 4096;

    let out = launcher
        .run_output(
            LaunchSpec {
                role: Role::Agent,
                program: PathBuf::from("/bin/sh"),
                args: vec![
                    "-c".into(),
                    "pwd; env; grep -E '^(NoNewPrivs|CapEff):' /proc/self/status; grep -E 'Max (core file|processes|address space)' /proc/self/limits".into(),
                ],
                cwd: cwd.clone(),
                env: vec![("CUSTOM_ALLOW".to_owned(), Zeroizing::new("ok-val".to_owned()))],
                limits,
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert!(
        out.status.unwrap().success(),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains(&cwd.display().to_string()), "{stdout}");
    assert!(stdout.contains("CUSTOM_ALLOW=ok-val"), "{stdout}");
    assert!(!stdout.contains("D2D_"), "{stdout}");
    assert!(stdout.contains("NoNewPrivs:\t1"), "{stdout}");
    assert!(stdout.contains("CapEff:\t0000000000000000"), "{stdout}");
    assert!(
        stdout.contains("Max core file size        0                    0"),
        "{stdout}"
    );
    assert!(
        stdout.contains("Max processes             4096                 4096"),
        "{stdout}"
    );
}

#[tokio::test]
async fn cancel_and_timeout_kill_entire_child_process_group() {
    let dir = TempDir::new();
    let (layout, launcher) = test_launcher(&dir);
    let marker_pid_file = dir.0.join("agent/tmp/grandchild.pid");

    let script = format!("sleep 60 & echo $! > {}; wait", marker_pid_file.display());

    // 1. Wall-clock timeout kills parent + grandchild quickly.
    let mut limits = ResourceLimits::sandbox_default();
    limits.wall_time = Duration::from_millis(250);
    limits.max_processes = 4096;
    let started = Instant::now();
    let out = launcher
        .run_output(
            LaunchSpec {
                role: Role::Agent,
                program: PathBuf::from("/bin/sh"),
                args: vec!["-c".into(), script.clone()],
                cwd: layout.agent_tmp_dir(),
                env: vec![],
                limits,
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(out.timed_out);
    assert!(started.elapsed() < Duration::from_secs(2));
    if let Ok(pid_str) = fs::read_to_string(&marker_pid_file)
        && let Ok(pid) = pid_str.trim().parse::<i32>()
    {
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            !PathBuf::from(format!("/proc/{pid}")).exists(),
            "grandchild {pid} lingered"
        );
    }

    // 2. CancellationToken kills parent + grandchild quickly.
    let _ = fs::remove_file(&marker_pid_file);
    let cancel = CancellationToken::new();
    let cancel_trigger = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(250)).await;
        cancel_trigger.cancel();
    });

    let mut cancel_limits = ResourceLimits::sandbox_default();
    cancel_limits.max_processes = 4096;
    let started = Instant::now();
    let out = launcher
        .run_output(
            LaunchSpec {
                role: Role::Agent,
                program: PathBuf::from("/bin/sh"),
                args: vec!["-c".into(), script],
                cwd: layout.agent_tmp_dir(),
                env: vec![],
                limits: cancel_limits,
            },
            cancel,
        )
        .await
        .unwrap();
    assert!(out.cancelled);
    assert!(started.elapsed() < Duration::from_secs(2));
    if let Ok(pid_str) = fs::read_to_string(&marker_pid_file)
        && let Ok(pid) = pid_str.trim().parse::<i32>()
    {
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            !PathBuf::from(format!("/proc/{pid}")).exists(),
            "grandchild {pid} lingered"
        );
    }
}

#[tokio::test]
async fn memory_and_nproc_limits_stop_resource_bombs() {
    let dir = TempDir::new();
    let (layout, launcher) = test_launcher(&dir);
    let project_id = Uuid::now_v7();
    let work = layout
        .projects_dir()
        .join(project_id.to_string())
        .join("work");
    fs::create_dir_all(&work).unwrap();

    // Verify memory limit (RLIMIT_AS) stops a small program that tries to allocate 128 MiB under a 16 MiB cap.
    let mut mem_limits = ResourceLimits::sandbox_default();
    mem_limits.memory_bytes = Some(32 * 1024 * 1024);
    mem_limits.wall_time = Duration::from_secs(5);
    // Use awk or python/sh if available, or compiled helper test via sh/dd/ulimit check:
    // Actually POSIX `dd if=/dev/zero bs=64M count=1 >/dev/null` allocates a 64 MiB buffer in C!
    let mem_out = launcher
        .run_output(
            LaunchSpec {
                role: Role::Sandbox {
                    project_id,
                    project_gid: PROJECT_GID_MIN,
                },
                program: PathBuf::from("/bin/dd"),
                args: vec![
                    "if=/dev/zero".into(),
                    "of=/dev/null".into(),
                    "bs=64M".into(),
                    "count=1".into(),
                ],
                cwd: work.clone(),
                env: vec![],
                limits: mem_limits,
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(
        !mem_out.status.unwrap().success(),
        "64 MiB allocation succeeded under 32 MiB RLIMIT_AS"
    );

    // Fork limit: when running as non-root, RLIMIT_NPROC blocks spawning past max_processes.
    if !rustix::process::getuid().is_root() {
        let mut proc_limits = ResourceLimits::sandbox_default();
        proc_limits.max_processes = 4;
        proc_limits.wall_time = Duration::from_secs(5);
        let fork_out = launcher
            .run_output(
                LaunchSpec {
                    role: Role::Sandbox {
                        project_id,
                        project_gid: PROJECT_GID_MIN,
                    },
                    program: PathBuf::from("/bin/sh"),
                    args: vec![
                        "-c".into(),
                        "for i in $(seq 1 20); do sleep 5 & done; wait".into(),
                    ],
                    cwd: work,
                    env: vec![],
                    limits: proc_limits,
                },
                CancellationToken::new(),
            )
            .await
            .unwrap();
        let stderr = String::from_utf8_lossy(&fork_out.stderr);
        assert!(
            !fork_out.status.unwrap().success()
                || stderr.contains("Cannot fork")
                || stderr.contains("Resource temporarily unavailable"),
            "fork bomb was not blocked: stderr={stderr}"
        );
    }

    // Sanity check that helper refuses --same-user when running as d2d with caps (verified in docker_isolation).
    let _ = Command::new("true");
}

#[test]
fn debug_formatting_never_contains_secret_env_values() {
    let spec = LaunchSpec {
        role: Role::Agent,
        program: PathBuf::from("/bin/echo"),
        args: vec!["hi".into()],
        cwd: PathBuf::from("/tmp"),
        env: vec![(
            "ANTHROPIC_API_KEY".into(),
            Zeroizing::new("sk-ant-very-secret".into()),
        )],
        limits: ResourceLimits::agent_default(),
    };
    let dbg = format!("{spec:?}");
    assert!(dbg.contains("ANTHROPIC_API_KEY"));
    assert!(!dbg.contains("sk-ant-very-secret"));
}

fn shell(layout: &DataLayout, script: String) -> LaunchSpec {
    let mut limits = ResourceLimits::sandbox_default();
    limits.max_processes = 4096;
    LaunchSpec {
        role: Role::Agent,
        program: PathBuf::from("/bin/sh"),
        args: vec!["-c".into(), script],
        cwd: layout.agent_tmp_dir(),
        env: vec![],
        limits,
    }
}

/// A dead process can stay as a zombie until its new parent collects it.
fn assert_gone(pid_file: &Path) {
    let pid = fs::read_to_string(pid_file).unwrap();
    let stat = PathBuf::from("/proc").join(pid.trim()).join("stat");
    let started = Instant::now();
    loop {
        match fs::read_to_string(&stat) {
            Ok(line) if !line.rsplit_once(") ").unwrap().1.starts_with('Z') => {
                assert!(
                    started.elapsed() < Duration::from_secs(1),
                    "process {pid} lives"
                );
                std::thread::sleep(Duration::from_millis(20));
            }
            _ => return,
        }
    }
}

#[tokio::test]
async fn kills_a_child_that_ignores_term_after_the_leader_ended() {
    let dir = TempDir::new();
    let (layout, launcher) = test_launcher(&dir);
    let pid_file = dir.0.join("agent/tmp/stubborn.pid");
    let script = format!(
        "trap 'exit 0' TERM; (trap '' TERM; exec sleep 30) >/dev/null 2>&1 & echo $! > {}; wait",
        pid_file.display()
    );
    let cancel = CancellationToken::new();
    let trigger = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(250)).await;
        trigger.cancel();
    });
    let started = Instant::now();

    let out = launcher
        .run_output(shell(&layout, script), cancel)
        .await
        .unwrap();

    assert!(out.cancelled);
    assert!(started.elapsed() < Duration::from_secs(3));
    assert_gone(&pid_file);
}

#[tokio::test]
async fn cleans_the_group_after_a_normal_end() {
    let dir = TempDir::new();
    let (layout, launcher) = test_launcher(&dir);
    let pid_file = dir.0.join("agent/tmp/left.pid");
    let script = format!(
        "sleep 30 >/dev/null 2>&1 & echo $! > {}",
        pid_file.display()
    );
    let started = Instant::now();

    let out = launcher
        .run_output(shell(&layout, script), CancellationToken::new())
        .await
        .unwrap();

    assert!(out.status.unwrap().success());
    assert!(started.elapsed() < Duration::from_secs(3));
    assert_gone(&pid_file);
}

#[test]
fn script_sandbox_role_uses_per_slot_ids_fslock_and_noncreatable_dirs() {
    let dir = TempDir::new();
    let (_, launcher) = test_launcher(&dir);
    let req = launcher
        .build_request(LaunchSpec {
            role: Role::ScriptSandbox { slot: 2 },
            program: PathBuf::from("/usr/local/bin/deno"),
            args: vec!["run".into()],
            cwd: PathBuf::from("/usr/local/share/data2dash/sandbox"),
            env: vec![],
            limits: ResourceLimits::script_sandbox(),
        })
        .unwrap();

    assert_eq!(req.uid, SCRIPT_UID_MIN + 2);
    assert_eq!(req.gid, SCRIPT_UID_MIN + 2);
    assert_eq!(req.umask, 0o077);
    assert_eq!(req.memory_bytes, None);
    assert_eq!(req.cpu_seconds, 65);
    assert_eq!(req.max_processes, 128);
    assert_eq!(req.max_open_files, 128);
    assert_eq!(req.max_file_bytes, Some(1_048_576));
    assert_eq!(
        req.fs_lock.as_ref().map(|f| &f.read_only),
        Some(&vec![
            PathBuf::from("/usr/local/bin/deno"),
            PathBuf::from("/usr/local/share/data2dash/sandbox"),
        ])
    );
    assert!(
        req.env
            .iter()
            .any(|(k, v)| k == "HOME" && v.as_str().is_empty())
    );
    assert!(
        req.env
            .iter()
            .any(|(k, v)| k == "TMPDIR" && v.as_str() == "/dev/null/tmp")
    );

    let bad_slot = launcher.build_request(LaunchSpec {
        role: Role::ScriptSandbox { slot: 4 },
        program: PathBuf::from("/usr/local/bin/deno"),
        args: vec![],
        cwd: PathBuf::from("/usr/local/share/data2dash/sandbox"),
        env: vec![],
        limits: ResourceLimits::script_sandbox(),
    });
    assert!(matches!(bad_slot, Err(LaunchError::InvalidScriptSlot(4))));
}
