//! Hardened Deno 2 script sandbox runner, per-slot UID/GID pool, outer watchdogs, and lifecycle cleanup.

pub mod error;
pub mod ipc;
pub mod query;
pub mod rows;
pub mod session;
pub mod watchdog;

use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

use bytes::Bytes;
use data2dash_protocol::scripts::{
    DEFAULT_MAX_FETCH_REQUEST_BYTES, DEFAULT_MAX_FETCH_REQUESTS, DEFAULT_MAX_FETCH_RESPONSE_BYTES,
    DEFAULT_MAX_LOG_BYTES, DEFAULT_MAX_LOG_ENTRIES, DEFAULT_MAX_LOG_ENTRY_BYTES,
    DEFAULT_MAX_REDIRECTS, DEFAULT_MAX_RESULT_BYTES, DEFAULT_MAX_RESULT_ROWS,
    DEFAULT_SCRIPT_MEMORY_BYTES, DEFAULT_SCRIPT_WALL_TIME_SECS, MAX_SCRIPT_CODE_BYTES, RunScript,
    RunScriptAnswer, ScriptErrorCode, ScriptEvent,
};
use tokio::{
    io::AsyncWriteExt,
    sync::{Notify, OwnedSemaphorePermit, Semaphore, mpsc},
    task::JoinHandle,
    time::{Instant, sleep_until},
};
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

pub use self::{
    error::{ScriptError, sanitize_user_message},
    query::{
        QueryCall, QueryResult, SavedQueryExecutor, ScriptQueryError, UnavailableQueryExecutor,
    },
};
use self::{
    ipc::{InitLimits, InitPayload, generate_nonce, read_stderr_tail},
    session::{QueuedReply, ReplyQueue, SessionFailure, SessionParams, run_session},
    watchdog::watch_process_group_rss,
};
use crate::{
    launcher::{
        Launcher,
        ids::SCRIPT_SLOTS,
        spec::{LaunchSpec, ResourceLimits, Role},
    },
    net::{ApprovedHosts, SafeFetcher},
};

pub const DEFAULT_DENO_BIN: &str = "/usr/local/bin/deno";
pub const DEFAULT_SANDBOX_DIR: &str = "/usr/local/share/data2dash/sandbox";
const NATIVE_DENO_BIN: &str = "/usr/libexec/data2dash/deno";
const NATIVE_SANDBOX_DIR: &str = "/usr/share/data2dash/sandbox";

#[derive(Clone, Debug)]
pub struct ScriptLimits {
    pub wall_time: Duration,
    pub memory_bytes: u64,
    pub max_fetch_requests: u32,
    pub max_redirects: u32,
    pub max_fetch_response_bytes: usize,
    pub max_fetch_request_bytes: usize,
    pub max_query_calls: u32,
    pub max_result_rows: usize,
    pub max_result_bytes: usize,
    pub max_log_entries: usize,
    pub max_log_entry_bytes: usize,
    pub max_log_bytes: usize,
    pub max_processes: u64,
    pub max_concurrent: usize,
    pub max_waiting: usize,
    pub rss_poll_interval: Duration,
}

impl Default for ScriptLimits {
    fn default() -> Self {
        Self {
            wall_time: Duration::from_secs(DEFAULT_SCRIPT_WALL_TIME_SECS),
            memory_bytes: DEFAULT_SCRIPT_MEMORY_BYTES,
            max_fetch_requests: DEFAULT_MAX_FETCH_REQUESTS,
            max_redirects: DEFAULT_MAX_REDIRECTS,
            max_fetch_response_bytes: DEFAULT_MAX_FETCH_RESPONSE_BYTES,
            max_fetch_request_bytes: DEFAULT_MAX_FETCH_REQUEST_BYTES,
            max_query_calls: 20,
            max_result_rows: DEFAULT_MAX_RESULT_ROWS,
            max_result_bytes: DEFAULT_MAX_RESULT_BYTES,
            max_log_entries: DEFAULT_MAX_LOG_ENTRIES,
            max_log_entry_bytes: DEFAULT_MAX_LOG_ENTRY_BYTES,
            max_log_bytes: DEFAULT_MAX_LOG_BYTES,
            max_processes: 128,
            max_concurrent: SCRIPT_SLOTS,
            max_waiting: 8,
            rss_poll_interval: Duration::from_millis(25),
        }
    }
}

#[derive(Clone, Debug)]
pub struct ScriptConfig {
    pub deno_bin: PathBuf,
    pub sandbox_dir: PathBuf,
    pub deno_dir: PathBuf,
    pub limits: ScriptLimits,
}

impl Default for ScriptConfig {
    fn default() -> Self {
        Self {
            deno_bin: PathBuf::from(DEFAULT_DENO_BIN),
            sandbox_dir: PathBuf::from(DEFAULT_SANDBOX_DIR),
            // Non-creatable path even under root (ENOTDIR) so Deno never writes a cache directory.
            deno_dir: PathBuf::from("/dev/null/deno"),
            limits: ScriptLimits::default(),
        }
    }
}

struct WaitingGuard<'a>(&'a AtomicUsize);

impl Drop for WaitingGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

struct SlotGuard {
    slot: u8,
    free: Arc<Mutex<VecDeque<u8>>>,
    _permit: OwnedSemaphorePermit,
}

impl Drop for SlotGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.free.lock() {
            guard.push_back(self.slot);
        }
    }
}

/// Runs untrusted JavaScript/TypeScript scripts inside zero-permission Deno 2 sandboxes.
pub struct ScriptRunner {
    launcher: Launcher,
    config: ScriptConfig,
    fetcher: Arc<SafeFetcher>,
    queries: Arc<dyn SavedQueryExecutor>,
    slots: Arc<Semaphore>,
    free_slots: Arc<Mutex<VecDeque<u8>>>,
    waiting: AtomicUsize,
}

impl ScriptRunner {
    #[must_use]
    pub fn new(
        launcher: Launcher,
        config: ScriptConfig,
        fetcher: Arc<SafeFetcher>,
        queries: Arc<dyn SavedQueryExecutor>,
    ) -> Self {
        let count = config.limits.max_concurrent.clamp(1, SCRIPT_SLOTS);
        let free: VecDeque<u8> = (0..count as u8).collect();
        let slots = Arc::new(Semaphore::new(count));
        Self {
            launcher,
            config,
            fetcher,
            queries,
            slots,
            free_slots: Arc::new(Mutex::new(free)),
            waiting: AtomicUsize::new(0),
        }
    }

    pub async fn run(
        &self,
        req: RunScript,
        events: mpsc::Sender<ScriptEvent>,
        rows_tx: mpsc::Sender<Bytes>,
        stop: CancellationToken,
    ) -> Result<RunScriptAnswer, ScriptError> {
        if req.code.trim().is_empty() {
            return Err(ScriptError::new(
                ScriptErrorCode::InvalidReturn,
                "script code cannot be empty",
            ));
        }
        if req.code.len() > MAX_SCRIPT_CODE_BYTES {
            return Err(ScriptError::new(
                ScriptErrorCode::RuntimeError,
                "script source exceeds maximum allowed size",
            ));
        }

        let approved = Arc::new(ApprovedHosts::parse(&req.approved_hosts)?);
        let slot_guard = self.acquire_slot(&stop).await?;
        self.run_with_slot(slot_guard.slot, req, approved, events, rows_tx, stop)
            .await
    }

    async fn acquire_slot(&self, stop: &CancellationToken) -> Result<SlotGuard, ScriptError> {
        let permit = if let Ok(permit) = self.slots.clone().try_acquire_owned() {
            permit
        } else {
            let max_waiting = self.config.limits.max_waiting;
            if self
                .waiting
                .try_update(Ordering::AcqRel, Ordering::Acquire, |cur| {
                    (cur < max_waiting).then_some(cur + 1)
                })
                .is_err()
            {
                return Err(ScriptError::new(
                    ScriptErrorCode::Busy,
                    "too many scripts are queued or running",
                ));
            }
            let _guard = WaitingGuard(&self.waiting);

            tokio::select! {
                () = stop.cancelled() => return Err(ScriptError::new(ScriptErrorCode::Cancelled, "script cancelled")),
                permit = self.slots.clone().acquire_owned() => permit.map_err(|_| {
                    ScriptError::new(ScriptErrorCode::Internal, "script runner stopped")
                })?,
            }
        };

        let slot = self
            .free_slots
            .lock()
            .ok()
            .and_then(|mut q| q.pop_front())
            .ok_or_else(|| ScriptError::new(ScriptErrorCode::Internal, "no sandbox slot free"))?;

        Ok(SlotGuard {
            slot,
            free: self.free_slots.clone(),
            _permit: permit,
        })
    }

    async fn run_with_slot(
        &self,
        slot: u8,
        req: RunScript,
        approved: Arc<ApprovedHosts>,
        events_tx: mpsc::Sender<ScriptEvent>,
        rows_tx: mpsc::Sender<Bytes>,
        stop: CancellationToken,
    ) -> Result<RunScriptAnswer, ScriptError> {
        let started = Instant::now();
        let limits = &self.config.limits;
        let deadline = started + limits.wall_time;
        let nonce = generate_nonce()?;

        let mut handle = self
            .launcher
            .spawn(self.build_launch_spec(slot))
            .map_err(|err| {
                tracing::error!(%err, "failed to launch script sandbox");
                ScriptError::new(ScriptErrorCode::Internal, "script sandbox failed to start")
            })?;

        let mut stdin = handle.stdin().ok_or_else(|| {
            ScriptError::new(ScriptErrorCode::Internal, "sandbox stdin unavailable")
        })?;
        let stdout = handle.stdout().ok_or_else(|| {
            ScriptError::new(ScriptErrorCode::Internal, "sandbox stdout unavailable")
        })?;
        let stderr = handle.stderr().ok_or_else(|| {
            ScriptError::new(ScriptErrorCode::Internal, "sandbox stderr unavailable")
        })?;

        let init = InitPayload {
            nonce: &nonce,
            code: &req.code,
            params: &req.params,
            limits: InitLimits {
                max_rows: limits.max_result_rows,
                max_result_bytes: limits.max_result_bytes,
            },
        };
        let mut init_line = serde_json::to_vec(&init).map_err(|_| {
            ScriptError::new(
                ScriptErrorCode::Internal,
                "failed to serialize script input",
            )
        })?;
        init_line.push(b'\n');

        let stderr_task = tokio::spawn(read_stderr_tail(stderr));
        let (reply_tx, mut reply_rx) = mpsc::channel::<QueuedReply>(32);
        let queued_bytes = Arc::new(AtomicUsize::new(0));
        let queued_bytes_writer = queued_bytes.clone();
        let overflow_notify = Arc::new(Notify::new());
        let reply_queue = ReplyQueue::new(reply_tx, queued_bytes, overflow_notify.clone());

        let stdin_task = tokio::spawn(async move {
            if stdin.write_all(&init_line).await.is_err() || stdin.flush().await.is_err() {
                return;
            }
            while let Some(item) = reply_rx.recv().await {
                let res = stdin.write_all(&item.line).await;
                queued_bytes_writer.fetch_sub(item.bytes, Ordering::AcqRel);
                if res.is_err() || stdin.flush().await.is_err() {
                    break;
                }
            }
        });

        let watchdog_cancel = CancellationToken::new();
        let max_rss_kib = (limits.memory_bytes / 1024).max(1);
        let mut watchdog_task = handle.pid().map(|pid| {
            let cancel = watchdog_cancel.clone();
            let poll = limits.rss_poll_interval;
            tokio::spawn(
                async move { watch_process_group_rss(pid, max_rss_kib, poll, cancel).await },
            )
        });

        let rpc_cancel = stop.child_token();
        let aborted = Arc::new(AtomicBool::new(false));

        let session_res = {
            let session_fut = run_session(SessionParams {
                project_id: req.project_id,
                nonce: &nonce,
                sandbox_dir: &self.config.sandbox_dir,
                deno_bin: &self.config.deno_bin,
                limits,
                started,
                deadline,
                approved,
                fetcher: self.fetcher.clone(),
                queries: self.queries.clone(),
                stdout,
                events_tx,
                rows_tx,
                reply_queue,
                overflow_notify,
                rpc_cancel: rpc_cancel.clone(),
                aborted: aborted.clone(),
            });

            tokio::select! {
                res = session_fut => res,
                () = stop.cancelled() => Err(SessionFailure::Script(ScriptError::new(
                    ScriptErrorCode::Cancelled,
                    "script execution cancelled",
                ))),
                () = sleep_until(deadline) => Err(SessionFailure::Script(ScriptError::new(
                    ScriptErrorCode::Timeout,
                    "script execution exceeded time limit",
                ))),
                true = wait_watchdog(&mut watchdog_task) => Err(SessionFailure::Script(ScriptError::new(
                    ScriptErrorCode::MemoryLimit,
                    "script exceeded memory limit",
                ))),
            }
        };

        // Always abort background work and kill the entire process group before returning.
        aborted.store(true, Ordering::Release);
        watchdog_cancel.cancel();
        rpc_cancel.cancel();
        drop(stdin_task);

        let _status = handle.kill_tree().await;
        let stderr_tail = stderr_task.await.unwrap_or_default();
        let watchdog_triggered = if let Some(task) = watchdog_task {
            matches!(task.await, Ok(true))
        } else {
            false
        };

        match session_res {
            Ok(answer) => Ok(answer),
            Err(SessionFailure::Script(err)) => Err(err),
            Err(SessionFailure::Eof) => {
                if watchdog_triggered || is_v8_oom(&stderr_tail) {
                    return Err(ScriptError::new(
                        ScriptErrorCode::MemoryLimit,
                        "script exceeded memory limit",
                    ));
                }
                tracing::debug!(
                    stderr = %sanitize_user_message(&stderr_tail, &nonce, &self.config.sandbox_dir, &self.config.deno_bin),
                    "deno sandbox exited without result frame"
                );
                Err(ScriptError::new(
                    ScriptErrorCode::RuntimeError,
                    "script process terminated unexpectedly",
                ))
            }
        }
    }

    fn build_launch_spec(&self, slot: u8) -> LaunchSpec {
        let limits = &self.config.limits;
        let heap_mb = (limits.memory_bytes / (1024 * 1024)).max(16);
        let import_map = self.config.sandbox_dir.join("import_map.json");
        let harness = self.config.sandbox_dir.join("harness.ts");

        LaunchSpec {
            role: Role::ScriptSandbox { slot },
            program: self.config.deno_bin.clone(),
            args: vec![
                "run".to_owned(),
                "--no-code-cache".to_owned(),
                "--no-remote".to_owned(),
                "--no-npm".to_owned(),
                "--no-prompt".to_owned(),
                "--cached-only".to_owned(),
                "--no-config".to_owned(),
                "--no-lock".to_owned(),
                "--deny-read".to_owned(),
                "--deny-write".to_owned(),
                "--deny-net".to_owned(),
                "--deny-env".to_owned(),
                "--deny-run".to_owned(),
                "--deny-ffi".to_owned(),
                "--deny-sys".to_owned(),
                "--deny-import".to_owned(),
                format!("--import-map={}", import_map.display()),
                format!("--v8-flags=--max-old-space-size={heap_mb}"),
                harness.display().to_string(),
            ],
            cwd: self.config.sandbox_dir.clone(),
            env: vec![
                (
                    "DENO_DIR".to_owned(),
                    Zeroizing::new(self.config.deno_dir.display().to_string()),
                ),
                (
                    "DENO_NO_UPDATE_CHECK".to_owned(),
                    Zeroizing::new("1".to_owned()),
                ),
            ],
            limits: ResourceLimits {
                wall_time: limits.wall_time,
                cpu_seconds: limits.wall_time.as_secs().saturating_add(5),
                memory_bytes: None,
                max_processes: limits.max_processes,
                max_open_files: 128,
                max_file_bytes: Some(1_048_576),
            },
        }
    }
}

async fn wait_watchdog(task: &mut Option<JoinHandle<bool>>) -> bool {
    let Some(handle) = task.as_mut() else {
        return std::future::pending().await;
    };
    let triggered = matches!(handle.await, Ok(true));
    *task = None;
    triggered
}

fn is_v8_oom(stderr: &str) -> bool {
    stderr.contains("JavaScript heap out of memory")
        || stderr.contains("Allocation failed - JavaScript heap out of memory")
        || stderr.contains("Reached heap limit")
}

/// Resolves `deno` binary and sandbox directory from environment overrides or default paths.
#[must_use]
pub fn config_from_env() -> ScriptConfig {
    let mut config = ScriptConfig::default();
    if let Ok(bin) = std::env::var("D2D_DENO_BIN")
        && !bin.trim().is_empty()
    {
        config.deno_bin = PathBuf::from(bin);
    } else if !config.deno_bin.is_file() && std::path::Path::new(NATIVE_DENO_BIN).is_file() {
        config.deno_bin = PathBuf::from(NATIVE_DENO_BIN);
    }
    if let Ok(dir) = std::env::var("D2D_SANDBOX_DIR")
        && !dir.trim().is_empty()
    {
        config.sandbox_dir = PathBuf::from(dir);
    } else if !config.sandbox_dir.is_dir() && std::path::Path::new(NATIVE_SANDBOX_DIR).is_dir() {
        config.sandbox_dir = PathBuf::from(NATIVE_SANDBOX_DIR);
    }
    config
}

/// Test helper for constructing `FeatureContext` without configuring a real Deno sandbox.
#[cfg(any(test, feature = "test-support"))]
#[must_use]
pub fn unavailable_for_context(
    layout: &crate::layout::DataLayout,
    switch: crate::launcher::UserSwitch,
) -> Arc<ScriptRunner> {
    let launcher = Launcher::new(layout.clone(), switch);
    let fetcher = Arc::new(SafeFetcher::system().expect("system HTTP client"));
    let queries = Arc::new(UnavailableQueryExecutor);
    Arc::new(ScriptRunner::new(
        launcher,
        ScriptConfig::default(),
        fetcher,
        queries,
    ))
}
