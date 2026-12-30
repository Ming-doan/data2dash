//! Hardened child process launcher with privilege separation and process-group termination.

pub mod ids;
pub mod spec;
#[cfg(test)]
mod tests;

use std::{
    env, io,
    path::PathBuf,
    process::{Command as StdCommand, ExitStatus, Stdio},
    time::Duration,
};

use rustix::process::{Pid, WaitId, WaitIdOptions, waitid};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::{Child, ChildStderr, ChildStdin, ChildStdout, Command},
    time::{sleep, timeout},
};
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

use self::{
    ids::{IdError, ResolvedIds, is_env_key_allowed},
    spec::{EXEC_SPEC_ENV, ExecRequest, FsLock, LaunchSpec, ResourceLimits, Role},
};
use crate::layout::DataLayout;

const KILL_GRACE: Duration = Duration::from_secs(1);
const EXIT_CHECK: Duration = Duration::from_millis(20);

/// Controls whether child processes switch UID/GID via `data2dash-exec` or run as the current user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UserSwitch {
    Helper(PathBuf),
    CurrentUser,
}

/// Errors from [`Launcher`].
#[derive(Debug, thiserror::Error)]
pub enum LaunchError {
    #[error("environment variable {0:?} is not allowed for child processes")]
    InvalidEnvKey(String),
    #[error("project GID {0} is outside {1}..={2}")]
    InvalidProjectGid(u32, u32, u32),
    #[error("script slot {0} is outside 0..{slot_count}", slot_count = ids::SCRIPT_SLOTS)]
    InvalidScriptSlot(u8),
    #[error("cannot resolve Data2Dash system identities: {0}")]
    Identity(#[from] IdError),
    #[error("cannot locate data2dash-exec helper binary")]
    MissingHelper,
    #[error("cannot start or manage child process: {0}")]
    Io(#[from] io::Error),
    #[error("cannot encode launch request")]
    Serialize,
}

/// Output captured by [`Launcher::run_output`].
#[derive(Debug)]
pub struct RunOutput {
    pub status: Option<ExitStatus>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub timed_out: bool,
    pub cancelled: bool,
}

/// Spawns constrained `agent` and `sandbox` processes via `data2dash-exec`.
#[derive(Clone, Debug)]
pub struct Launcher {
    layout: DataLayout,
    user_switch: UserSwitch,
}

impl Launcher {
    #[must_use]
    pub fn new(layout: DataLayout, user_switch: UserSwitch) -> Self {
        Self {
            layout,
            user_switch,
        }
    }

    /// Spawns a child process with cleared environment, allow-listed variables, and limits.
    pub fn spawn(&self, spec: LaunchSpec) -> Result<ChildHandle, LaunchError> {
        let request = self.build_request(spec)?;
        let (helper, same_user) = self.resolve_helper()?;
        let payload =
            Zeroizing::new(serde_json::to_string(&request).map_err(|_| LaunchError::Serialize)?);

        let mut cmd = Command::new(&helper);
        cmd.arg("run");
        if same_user {
            cmd.arg("--same-user");
        }
        cmd.env_clear()
            .env(EXEC_SPEC_ENV, payload.as_str())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(false);

        let child = cmd.spawn()?;
        let pid = child.id();
        Ok(ChildHandle {
            child,
            helper,
            pid,
            reaped: false,
        })
    }

    /// Runs a child process to completion. Its process group is killed at the end, also when the
    /// child ended by itself, so nothing that it started stays behind.
    pub async fn run_output(
        &self,
        spec: LaunchSpec,
        cancel: CancellationToken,
    ) -> Result<RunOutput, LaunchError> {
        self.run_with_optional_stdin(spec, None, cancel).await
    }

    /// Runs a child process to completion while feeding `stdin_bytes` to its standard input.
    pub async fn run_with_stdin(
        &self,
        spec: LaunchSpec,
        stdin_bytes: &[u8],
        cancel: CancellationToken,
    ) -> Result<RunOutput, LaunchError> {
        self.run_with_optional_stdin(spec, Some(stdin_bytes), cancel)
            .await
    }

    async fn run_with_optional_stdin(
        &self,
        spec: LaunchSpec,
        stdin_bytes: Option<&[u8]>,
        cancel: CancellationToken,
    ) -> Result<RunOutput, LaunchError> {
        let wall_time = spec.limits.wall_time;
        let mut handle = self.spawn(spec)?;

        // Without bytes the input is closed at once, because some programs read it to its end.
        let stdin = handle.stdin();
        let feed = async move {
            if let (Some(bytes), Some(mut stdin)) = (stdin_bytes, stdin) {
                let _ = stdin.write_all(bytes).await;
                let _ = stdin.shutdown().await;
            }
        };

        let stdout_task = handle.stdout().map(|mut out| {
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let _ = out.read_to_end(&mut buf).await;
                buf
            })
        });
        let stderr_task = handle.stderr().map(|mut err| {
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let _ = err.read_to_end(&mut buf).await;
                buf
            })
        });

        let mut timed_out = false;
        let mut cancelled = false;
        let finish = async {
            tokio::select! {
                () = handle.exited() => {}
                () = sleep(wall_time) => timed_out = true,
                () = cancel.cancelled() => cancelled = true,
            }
            handle.kill_tree().await
        };
        // Together, so that the time limit also holds while the child does not read.
        let ((), status) = tokio::join!(feed, finish);
        let status = status?;
        let status = (!timed_out && !cancelled).then_some(status);

        let stdout = match stdout_task {
            Some(task) => task.await.unwrap_or_default(),
            None => Vec::new(),
        };
        let stderr = match stderr_task {
            Some(task) => task.await.unwrap_or_default(),
            None => Vec::new(),
        };

        Ok(RunOutput {
            status,
            stdout,
            stderr,
            timed_out,
            cancelled,
        })
    }

    /// Runs an interactive child process inheriting the caller's terminal directly.
    pub async fn run_interactive(&self, spec: LaunchSpec) -> Result<ExitStatus, LaunchError> {
        let request = self.build_request(spec)?;
        let (helper, same_user) = self.resolve_helper()?;
        let payload =
            Zeroizing::new(serde_json::to_string(&request).map_err(|_| LaunchError::Serialize)?);

        let mut cmd = Command::new(&helper);
        cmd.args(["run", "--foreground"]);
        if same_user {
            cmd.arg("--same-user");
        }
        cmd.env_clear()
            .env(EXEC_SPEC_ENV, payload.as_str())
            .stdin(Stdio::inherit())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit());

        let mut child = cmd.spawn()?;
        Ok(child.wait().await?)
    }

    fn resolve_helper(&self) -> Result<(PathBuf, bool), LaunchError> {
        match &self.user_switch {
            UserSwitch::Helper(path) => Ok((path.clone(), false)),
            UserSwitch::CurrentUser => {
                let path = find_current_user_helper().ok_or(LaunchError::MissingHelper)?;
                Ok((path, true))
            }
        }
    }

    fn resolved_ids(&self) -> Result<ResolvedIds, LaunchError> {
        match &self.user_switch {
            UserSwitch::Helper(_) => Ok(ResolvedIds::resolve()?),
            UserSwitch::CurrentUser => Ok(ResolvedIds::container_defaults()),
        }
    }

    fn build_request(&self, spec: LaunchSpec) -> Result<ExecRequest, LaunchError> {
        for (key, _) in &spec.env {
            if !is_env_key_allowed(key) {
                return Err(LaunchError::InvalidEnvKey(key.clone()));
            }
        }

        let ids = self.resolved_ids()?;
        let (uid, gid, umask, default_home, default_tmp, default_path) = match &spec.role {
            Role::Agent => (
                ids.agent_uid,
                ids.agent_gid,
                0o077,
                self.layout.agent_home_dir(),
                self.layout.agent_tmp_dir(),
                format!(
                    "{}:/usr/local/bin:/usr/bin:/bin",
                    self.layout.agent_bin_dir().display()
                ),
            ),
            Role::Sandbox {
                project_id,
                project_gid,
            } => {
                if !ids.is_valid_project_gid(*project_gid) {
                    return Err(LaunchError::InvalidProjectGid(
                        *project_gid,
                        ids.project_gid_min,
                        ids.project_gid_max,
                    ));
                }
                let work_dir = self
                    .layout
                    .projects_dir()
                    .join(project_id.to_string())
                    .join("work");
                (
                    ids.sandbox_uid,
                    *project_gid,
                    0o027,
                    work_dir.clone(),
                    work_dir,
                    "/usr/local/bin:/usr/bin:/bin".to_owned(),
                )
            }
            Role::ScriptSandbox { slot } => {
                let (uid, gid) = ids
                    .script_slot(*slot)
                    .ok_or(LaunchError::InvalidScriptSlot(*slot))?;
                (
                    uid,
                    gid,
                    0o077,
                    PathBuf::new(),
                    PathBuf::from("/dev/null/tmp"),
                    "/usr/local/bin:/usr/bin:/bin".to_owned(),
                )
            }
        };

        let mut env = Vec::with_capacity(spec.env.len() + 3);
        let has_key = |target: &str| spec.env.iter().any(|(k, _)| k == target);
        if !has_key("HOME") {
            env.push((
                "HOME".to_owned(),
                Zeroizing::new(default_home.display().to_string()),
            ));
        }
        if !has_key("TMPDIR") {
            env.push((
                "TMPDIR".to_owned(),
                Zeroizing::new(default_tmp.display().to_string()),
            ));
        }
        if !has_key("PATH") {
            env.push(("PATH".to_owned(), Zeroizing::new(default_path)));
        }
        env.extend(spec.env);

        let ResourceLimits {
            wall_time: _,
            cpu_seconds,
            memory_bytes,
            max_processes,
            max_open_files,
            max_file_bytes,
        } = spec.limits;

        let fs_lock = match &spec.role {
            Role::ScriptSandbox { .. } => Some(FsLock {
                read_only: vec![spec.program.clone(), spec.cwd.clone()],
                require_landlock: std::env::var("D2D_REQUIRE_LANDLOCK")
                    .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true")),
            }),
            _ => None,
        };

        Ok(ExecRequest {
            uid,
            gid,
            umask,
            program: spec.program,
            args: spec.args,
            cwd: spec.cwd,
            env,
            cpu_seconds,
            memory_bytes,
            max_processes,
            max_open_files,
            max_file_bytes,
            fs_lock,
        })
    }
}

/// Handle to a running child process launched by [`Launcher`].
pub struct ChildHandle {
    child: Child,
    helper: PathBuf,
    pid: Option<u32>,
    reaped: bool,
}

impl ChildHandle {
    #[must_use]
    pub fn pid(&self) -> Option<u32> {
        self.pid
    }

    pub fn stdin(&mut self) -> Option<ChildStdin> {
        self.child.stdin.take()
    }

    pub fn stdout(&mut self) -> Option<ChildStdout> {
        self.child.stdout.take()
    }

    pub fn stderr(&mut self) -> Option<ChildStderr> {
        self.child.stderr.take()
    }

    /// Ready when the child itself has ended. It is not collected yet: until [`Self::kill_tree`]
    /// its number stays taken, so that its process group can still be signalled safely.
    pub async fn exited(&self) {
        while !self.has_exited() {
            sleep(EXIT_CHECK).await;
        }
    }

    pub(crate) fn has_exited(&self) -> bool {
        let pid = self.pid.and_then(|pid| Pid::from_raw(pid.cast_signed()));
        let (Some(pid), false) = (pid, self.reaped) else {
            return true;
        };
        let options = WaitIdOptions::EXITED | WaitIdOptions::NOWAIT | WaitIdOptions::NOHANG;
        !matches!(waitid(WaitId::Pid(pid), options), Ok(None))
    }

    /// Ends the child's process group and collects the child. A child that still runs gets
    /// `SIGTERM` and 1s. `SIGKILL` follows always, because others in the group can outlive it.
    pub async fn kill_tree(&mut self) -> Result<ExitStatus, LaunchError> {
        if !self.reaped
            && let Some(pid) = self.pid
        {
            if !self.has_exited() {
                self.signal(pid, "term").await;
                let _ = timeout(KILL_GRACE, self.exited()).await;
            }
            self.signal(pid, "kill").await;
            let _ = self.child.start_kill();
        }
        let status = self.child.wait().await?;
        self.reaped = true;
        Ok(status)
    }

    async fn signal(&self, pid: u32, signal: &str) {
        let _ = Command::new(&self.helper)
            .args(["kill", &pid.to_string(), signal])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await;
    }
}

impl Drop for ChildHandle {
    fn drop(&mut self) {
        if self.reaped {
            return;
        }
        if let Some(pid) = self.pid {
            let _ = StdCommand::new(&self.helper)
                .args(["kill", &pid.to_string(), "kill"])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
        let _ = self.child.start_kill();
        let _ = self.child.try_wait();
    }
}

fn find_current_user_helper() -> Option<PathBuf> {
    if let Some(path) = env::var_os("D2D_EXEC_HELPER") {
        let path = PathBuf::from(path);
        if path.is_file() {
            return Some(path);
        }
    }
    if let Ok(exe) = env::current_exe() {
        for ancestor in exe.ancestors().skip(1).take(6) {
            let candidate = ancestor.join("data2dash-exec");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    for candidate in [
        "/usr/libexec/data2dash/data2dash-exec",
        "/usr/local/libexec/data2dash-exec",
    ] {
        let path = PathBuf::from(candidate);
        if path.is_file() {
            return Some(path);
        }
    }
    None
}
