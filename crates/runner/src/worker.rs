//! Runs one job of `data2dash-worker` as the sandbox user of a project.

use std::{
    env,
    fs::{self, DirBuilder, File, OpenOptions, Permissions},
    io,
    os::unix::{
        fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
        process::ExitStatusExt,
    },
    path::{Path, PathBuf},
    process::ExitStatus,
    time::Duration,
};

use data2dash_protocol::worker::{Job, JobRequest, Reply};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    sync::Semaphore,
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    launcher::{
        Launcher,
        spec::{LaunchSpec, ResourceLimits, Role},
    },
    projects::ProjectDir,
};

const PROGRAM: &str = "data2dash-worker";
/// What DuckDB may use. It writes to disk above this.
const DUCKDB_MEMORY_BYTES: u64 = 1024 * 1024 * 1024;
/// The address space of the whole worker.
const PROCESS_MEMORY_BYTES: u64 = 4 * 1024 * 1024 * 1024;
/// The same for a worker that reads a SQLite file, where SQLite itself stops at half of it. A
/// file can ask for any amount, and six such jobs can run at once on a runner with 4 GB.
const SQLITE_PROCESS_MEMORY_BYTES: u64 = 512 * 1024 * 1024;
const MAX_REPLY_BYTES: u64 = 32 * 1024 * 1024;
const MAX_OUTPUT_BYTES: u64 = 4 * 1024 * 1024 * 1024;
/// Previews and imports at the same time.
const HEAVY_JOBS: usize = 2;
/// Pages and queries at the same time.
const LIGHT_JOBS: usize = 4;

#[derive(Debug, thiserror::Error)]
pub enum WorkerError {
    #[error("the worker took too long")]
    Timeout,
    #[error("the worker needed too much memory")]
    OutOfMemory,
    #[error("the job was cancelled")]
    Cancelled,
    #[error("the worker failed: {0}")]
    Failed(String),
}

impl From<io::Error> for WorkerError {
    fn from(error: io::Error) -> Self {
        Self::Failed(error.to_string())
    }
}

/// The folder of one job, the only place where its worker can write. It is removed when dropped.
pub struct JobDir(PathBuf);

impl JobDir {
    /// The job folder itself is closed to the sandbox user, so that it cannot put a link in the
    /// place of `out`.
    pub fn create(project: &ProjectDir) -> io::Result<Self> {
        let jobs = project.work.join("jobs");
        DirBuilder::new()
            .recursive(true)
            .mode(0o750)
            .create(&jobs)?;
        let dir = Self(jobs.join(Uuid::now_v7().to_string()));
        DirBuilder::new().mode(0o750).create(&dir.0)?;
        for name in ["out", "tmp"] {
            let path = dir.0.join(name);
            DirBuilder::new().mode(0o770).create(&path)?;
            fs::set_permissions(&path, Permissions::from_mode(0o770))?;
        }
        Ok(dir)
    }

    #[must_use]
    pub fn out(&self) -> PathBuf {
        self.0.join("out")
    }

    /// Copies a file that the worker wrote, so that the copy belongs to the runner. The worker is
    /// not trusted: a link or anything but a plain file is refused.
    pub fn take_output(&self, name: &str, to: &Path) -> io::Result<()> {
        if name.is_empty() || name.contains('/') || name.starts_with('.') {
            return Err(io::Error::from(io::ErrorKind::InvalidData));
        }
        let flags = rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK;
        let mut from: File = OpenOptions::new()
            .read(true)
            .custom_flags(i32::try_from(flags.bits()).map_err(io::Error::other)?)
            .open(self.out().join(name))?;
        let metadata = from.metadata()?;
        if !metadata.is_file() || metadata.nlink() != 1 || metadata.len() > MAX_OUTPUT_BYTES {
            return Err(io::Error::from(io::ErrorKind::InvalidData));
        }
        let mut copy = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o640)
            .open(to)?;
        io::copy(&mut from, &mut copy)?;
        copy.sync_all()
    }
}

impl Drop for JobDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub struct Worker {
    launcher: Launcher,
    heavy: Semaphore,
    light: Semaphore,
}

impl Worker {
    #[must_use]
    pub fn new(launcher: Launcher) -> Self {
        Self {
            launcher,
            heavy: Semaphore::new(HEAVY_JOBS),
            light: Semaphore::new(LIGHT_JOBS),
        }
    }

    /// Waits for a free place, runs the job and kills the worker after `wall_time`.
    pub async fn run(
        &self,
        project: &ProjectDir,
        dir: &JobDir,
        job: Job,
        wall_time: Duration,
        cancel: &CancellationToken,
    ) -> Result<Reply, WorkerError> {
        let (slots, process_memory) = match job {
            Job::Preview(_) | Job::Import { .. } => (&self.heavy, PROCESS_MEMORY_BYTES),
            Job::SqliteDiscover { .. } => (&self.heavy, SQLITE_PROCESS_MEMORY_BYTES),
            Job::Page { .. } | Job::Query { .. } => (&self.light, PROCESS_MEMORY_BYTES),
            Job::SqliteTest { .. } | Job::SqlitePage { .. } | Job::SqliteQuery { .. } => {
                (&self.light, SQLITE_PROCESS_MEMORY_BYTES)
            }
        };
        let _slot = tokio::select! {
            slot = slots.acquire() => slot.map_err(|_| WorkerError::Cancelled)?,
            () = cancel.cancelled() => return Err(WorkerError::Cancelled),
        };
        let request = JobRequest {
            work: dir.0.clone(),
            memory_bytes: DUCKDB_MEMORY_BYTES,
            job,
        };
        let input =
            serde_json::to_vec(&request).map_err(|error| WorkerError::Failed(error.to_string()))?;

        let program =
            program().ok_or_else(|| WorkerError::Failed(format!("{PROGRAM} is not installed")))?;
        let mut child = self
            .launcher
            .spawn(LaunchSpec {
                role: Role::Sandbox {
                    project_id: project.project_id,
                    project_gid: project.gid,
                },
                program,
                args: Vec::new(),
                cwd: dir.0.clone(),
                env: Vec::new(),
                limits: ResourceLimits {
                    wall_time,
                    cpu_seconds: wall_time.as_secs().saturating_mul(2).max(1),
                    memory_bytes: Some(process_memory),
                    // All jobs run as one user, so this counts the threads of all of them.
                    max_processes: 4096,
                    max_open_files: 512,
                    max_file_bytes: Some(MAX_OUTPUT_BYTES),
                },
            })
            .map_err(|error| WorkerError::Failed(error.to_string()))?;
        let (stdin, stdout, stderr) = (child.stdin(), child.stdout(), child.stderr());
        let (Some(mut stdin), Some(stdout), Some(mut stderr)) = (stdin, stdout, stderr) else {
            return Err(WorkerError::Failed("no pipe to the worker".to_owned()));
        };

        let exchange = async {
            let write = async move {
                // A worker that stopped early closes the pipe. Its status says why.
                let _ = stdin.write_all(&input).await;
            };
            let mut nowhere = tokio::io::sink();
            let drain = tokio::io::copy(&mut stderr, &mut nowhere);
            let ((), reply, _) = tokio::join!(write, read_reply(stdout), drain);
            child.exited().await;
            reply
        };
        let finished = tokio::select! {
            finished = exchange => finished,
            () = tokio::time::sleep(wall_time) => Err(WorkerError::Timeout),
            () = cancel.cancelled() => Err(WorkerError::Cancelled),
        };
        // Also after the worker ended, so that nothing that it started stays behind.
        let status = child.kill_tree().await;
        let reply = finished?;
        let status = status.map_err(|error| WorkerError::Failed(error.to_string()))?;
        if !status.success() {
            return Err(stopped(status));
        }
        serde_json::from_slice(&reply).map_err(|_| WorkerError::Failed("bad reply".to_owned()))
    }
}

async fn read_reply(mut stdout: impl AsyncRead + Unpin) -> Result<Vec<u8>, WorkerError> {
    let mut reply = Vec::new();
    (&mut stdout)
        .take(MAX_REPLY_BYTES)
        .read_to_end(&mut reply)
        .await?;
    // Read the rest too, so that the worker can end.
    let rest = tokio::io::copy(&mut stdout, &mut tokio::io::sink()).await?;
    if rest > 0 {
        return Err(WorkerError::Failed("the reply is too large".to_owned()));
    }
    Ok(reply)
}

fn stopped(status: ExitStatus) -> WorkerError {
    use rustix::process::Signal;

    let signal = |signal: Signal| status.signal() == Some(signal.as_raw());
    // Rust and C++ abort when there is no memory left. The kernel kills.
    if signal(Signal::ABORT) || signal(Signal::KILL) {
        WorkerError::OutOfMemory
    } else if signal(Signal::XCPU) {
        WorkerError::Timeout
    } else {
        WorkerError::Failed(status.to_string())
    }
}

/// The worker is installed next to the runner. Tests run from a folder some levels below the one
/// of the programs.
fn program() -> Option<PathBuf> {
    let exe = env::current_exe().ok()?;
    exe.ancestors()
        .skip(1)
        .take(6)
        .map(|folder| folder.join(PROGRAM))
        .find(|path| path.is_file())
}
