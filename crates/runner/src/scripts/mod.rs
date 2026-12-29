//! Hardened Deno 2 script sandbox runner, concurrency queue, IPC dispatcher, and lifecycle cleanup.

pub mod error;
pub mod ipc;
pub mod query;
pub mod rows;
pub mod watchdog;

use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU32, AtomicUsize, Ordering},
    },
    time::Duration,
};

use base64::{Engine as _, prelude::BASE64_STANDARD};
use bytes::Bytes;
use data2dash_protocol::scripts::{
    DEFAULT_MAX_FETCH_REQUEST_BYTES, DEFAULT_MAX_FETCH_REQUESTS, DEFAULT_MAX_FETCH_RESPONSE_BYTES,
    DEFAULT_MAX_LOG_BYTES, DEFAULT_MAX_LOG_ENTRIES, DEFAULT_MAX_LOG_ENTRY_BYTES,
    DEFAULT_MAX_REDIRECTS, DEFAULT_MAX_RESULT_BYTES, DEFAULT_MAX_RESULT_ROWS,
    DEFAULT_SCRIPT_MEMORY_BYTES, DEFAULT_SCRIPT_WALL_TIME_SECS, MAX_SCRIPT_CODE_BYTES, RunScript,
    RunScriptAnswer, ScriptErrorCode, ScriptEvent, ScriptLogEntry,
};
use serde_json::{Map, Value};
use tokio::{
    io::AsyncWriteExt,
    sync::{Semaphore, mpsc},
    task::JoinSet,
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
    ipc::{
        BoundedLineReader, DenoFetchParams, DenoQueryParams, DenoStdoutFrame, InitLimits,
        InitPayload, LineReadError, MAX_IPC_LINE_BYTES, MAX_UNFRAMED_STDOUT_BYTES, RunnerReply,
        RunnerRpcError, generate_nonce, parse_log_level, parse_script_error_code, read_stderr_tail,
    },
    rows::{RowCollector, RowPush},
    watchdog::watch_process_group_rss,
};
use crate::{
    launcher::{
        Launcher,
        spec::{LaunchSpec, ResourceLimits, Role},
    },
    net::{ApprovedHosts, FetchBudget, FetchRequest, SafeFetcher},
};

pub const DEFAULT_DENO_BIN: &str = "/usr/local/bin/deno";
pub const DEFAULT_SANDBOX_DIR: &str = "/usr/local/share/data2dash/sandbox";
const MAX_INFLIGHT_RPCS: usize = 16;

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
            max_concurrent: 4,
            max_waiting: 8,
            rss_poll_interval: Duration::from_millis(25),
        }
    }
}

#[derive(Clone, Debug)]
pub struct ScriptConfig {
    pub deno_bin: PathBuf,
    pub sandbox_dir: PathBuf,
    pub limits: ScriptLimits,
}

impl Default for ScriptConfig {
    fn default() -> Self {
        Self {
            deno_bin: PathBuf::from(DEFAULT_DENO_BIN),
            sandbox_dir: PathBuf::from(DEFAULT_SANDBOX_DIR),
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

/// Runs untrusted JavaScript/TypeScript scripts inside zero-permission Deno 2 sandboxes.
pub struct ScriptRunner {
    launcher: Launcher,
    config: ScriptConfig,
    fetcher: Arc<SafeFetcher>,
    queries: Arc<dyn SavedQueryExecutor>,
    slots: Arc<Semaphore>,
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
        let slots = Arc::new(Semaphore::new(config.limits.max_concurrent.max(1)));
        Self {
            launcher,
            config,
            fetcher,
            queries,
            slots,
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
        let _permit = self.acquire_slot(&stop).await?;
        self.run_with_permit(req, approved, events, rows_tx, stop)
            .await
    }

    async fn acquire_slot(
        &self,
        stop: &CancellationToken,
    ) -> Result<tokio::sync::OwnedSemaphorePermit, ScriptError> {
        if let Ok(permit) = self.slots.clone().try_acquire_owned() {
            return Ok(permit);
        }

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
            () = stop.cancelled() => Err(ScriptError::new(ScriptErrorCode::Cancelled, "script cancelled")),
            permit = self.slots.clone().acquire_owned() => permit.map_err(|_| {
                ScriptError::new(ScriptErrorCode::Internal, "script runner stopped")
            }),
        }
    }

    async fn run_with_permit(
        &self,
        req: RunScript,
        approved: Arc<ApprovedHosts>,
        events: mpsc::Sender<ScriptEvent>,
        rows_tx: mpsc::Sender<Bytes>,
        stop: CancellationToken,
    ) -> Result<RunScriptAnswer, ScriptError> {
        let started = Instant::now();
        let limits = &self.config.limits;
        let deadline = started + limits.wall_time;
        let nonce = generate_nonce()?;

        let mut handle = self
            .launcher
            .spawn(self.build_launch_spec())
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
        let (reply_tx, mut reply_rx) = mpsc::channel::<RunnerReply>(32);
        let stdin_task = tokio::spawn(async move {
            if stdin.write_all(&init_line).await.is_err() {
                return;
            }
            if stdin.flush().await.is_err() {
                return;
            }
            while let Some(reply) = reply_rx.recv().await {
                let Ok(mut line) = serde_json::to_vec(&reply) else {
                    continue;
                };
                line.push(b'\n');
                if stdin.write_all(&line).await.is_err() {
                    break;
                }
                let _ = stdin.flush().await;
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
        let mut watchdog_active = watchdog_task.is_some();

        let rpc_cancel = stop.child_token();
        let mut rpc_tasks = JoinSet::new();
        let fetch_budget = FetchBudget::new(
            limits.max_fetch_requests,
            limits.max_redirects,
            limits.max_fetch_response_bytes,
            limits.max_fetch_request_bytes,
        );
        let fetch_count = Arc::new(AtomicU32::new(0));
        let query_count = Arc::new(AtomicU32::new(0));
        let mut rows = RowCollector::new(limits.max_result_rows, limits.max_result_bytes, rows_tx);

        let mut log_entries = 0usize;
        let mut log_bytes = 0usize;
        let mut logs_truncated = false;
        let mut unframed_bytes = 0usize;

        let mut reader = BoundedLineReader::new(stdout, MAX_IPC_LINE_BYTES);
        let nonce_prefix = format!("{nonce} ");

        enum LoopOutcome {
            Done,
            ScriptErr(ScriptError),
            Eof,
            Timeout,
            MemoryLimit,
            Cancelled,
        }

        let outcome = 'ipc: loop {
            tokio::select! {
                () = stop.cancelled() => break LoopOutcome::Cancelled,
                () = sleep_until(deadline) => break LoopOutcome::Timeout,
                res = async {
                    match watchdog_task.as_mut() {
                        Some(task) => task.await,
                        None => std::future::pending().await,
                    }
                }, if watchdog_active => {
                    watchdog_active = false;
                    if matches!(res, Ok(true)) {
                        break LoopOutcome::MemoryLimit;
                    }
                }
                Some(joined) = rpc_tasks.join_next(), if !rpc_tasks.is_empty() => {
                    let _ = joined;
                }
                line_res = reader.next_line() => {
                    match line_res {
                        Ok(Some(line)) => {
                            let Some(json_part) = line.strip_prefix(&nonce_prefix) else {
                                unframed_bytes = unframed_bytes.saturating_add(line.len() + 1);
                                if unframed_bytes > MAX_UNFRAMED_STDOUT_BYTES {
                                    break LoopOutcome::ScriptErr(ScriptError::new(
                                        ScriptErrorCode::RuntimeError,
                                        "script produced excessive stdout output",
                                    ));
                                }
                                continue;
                            };

                            let Ok(frame) = serde_json::from_str::<DenoStdoutFrame>(json_part) else {
                                break LoopOutcome::ScriptErr(ScriptError::new(
                                    ScriptErrorCode::RuntimeError,
                                    "script emitted an invalid protocol message",
                                ));
                            };

                            match frame {
                                DenoStdoutFrame::Log { level, message } => {
                                    if log_entries >= limits.max_log_entries
                                        || log_bytes >= limits.max_log_bytes
                                    {
                                        logs_truncated = true;
                                        continue;
                                    }
                                    let sanitized = sanitize_user_message(
                                        &message,
                                        &nonce,
                                        &self.config.sandbox_dir,
                                        &self.config.deno_bin,
                                    );
                                    let clipped = clip_utf8(&sanitized, limits.max_log_entry_bytes);
                                    if log_bytes + clipped.len() > limits.max_log_bytes {
                                        logs_truncated = true;
                                        continue;
                                    }
                                    log_entries += 1;
                                    log_bytes += clipped.len();
                                    let entry = ScriptLogEntry {
                                        level: parse_log_level(&level),
                                        message: clipped,
                                        timestamp_ms: started.elapsed().as_millis() as u64,
                                    };
                                    if events.send(ScriptEvent::Log(entry)).await.is_err() {
                                        break LoopOutcome::Cancelled;
                                    }
                                }
                                DenoStdoutFrame::Req { id, method, params } => {
                                    if rpc_tasks.len() >= MAX_INFLIGHT_RPCS {
                                        let _ = reply_tx.send(RunnerReply {
                                            id,
                                            result: None,
                                            error: Some(RunnerRpcError {
                                                code: ScriptErrorCode::TooManyRequests.as_str(),
                                                message: "too many concurrent requests in flight".to_owned(),
                                            }),
                                        }).await;
                                        continue;
                                    }
                                    match method.as_str() {
                                        "fetch" => {
                                            self.spawn_fetch_rpc(
                                                &mut rpc_tasks,
                                                id,
                                                params,
                                                approved.clone(),
                                                fetch_budget.clone(),
                                                fetch_count.clone(),
                                                deadline,
                                                rpc_cancel.clone(),
                                                reply_tx.clone(),
                                            );
                                        }
                                        "query" => {
                                            self.spawn_query_rpc(
                                                &mut rpc_tasks,
                                                id,
                                                req.project_id,
                                                params,
                                                query_count.clone(),
                                                limits.max_query_calls,
                                                rpc_cancel.clone(),
                                                reply_tx.clone(),
                                            );
                                        }
                                        _ => {
                                            let _ = reply_tx.send(RunnerReply {
                                                id,
                                                result: None,
                                                error: Some(RunnerRpcError {
                                                    code: ScriptErrorCode::PermissionDenied.as_str(),
                                                    message: "unsupported sandbox RPC method".to_owned(),
                                                }),
                                            }).await;
                                        }
                                    }
                                }
                                DenoStdoutFrame::RowChunk { rows: chunk_rows } => {
                                    for row in chunk_rows {
                                        match rows.push_value(row).await {
                                            Ok(RowPush::Accepted) => {}
                                            Ok(RowPush::Truncated) => break,
                                            Err(err) => break 'ipc LoopOutcome::ScriptErr(err),
                                        }
                                    }
                                }
                                DenoStdoutFrame::Done { rows: inline_rows, truncated } => {
                                    if let Some(inline_rows) = inline_rows {
                                        for row in inline_rows {
                                            match rows.push_value(row).await {
                                                Ok(RowPush::Accepted) => {}
                                                Ok(RowPush::Truncated) => break,
                                                Err(err) => break 'ipc LoopOutcome::ScriptErr(err),
                                            }
                                        }
                                    }
                                    if truncated {
                                        rows.mark_truncated();
                                    }
                                    break LoopOutcome::Done;
                                }
                                DenoStdoutFrame::Error { code, message, line, column } => {
                                    let clean = sanitize_user_message(
                                        &message,
                                        &nonce,
                                        &self.config.sandbox_dir,
                                        &self.config.deno_bin,
                                    );
                                    let position = match (line, column) {
                                        (Some(l), Some(c)) if l > 0 && c > 0 => {
                                            Some(data2dash_protocol::sources::ErrorPosition {
                                                line: l,
                                                column: c,
                                            })
                                        }
                                        _ => None,
                                    };
                                    break LoopOutcome::ScriptErr(
                                        ScriptError::new(parse_script_error_code(&code), clean)
                                            .with_position(position),
                                    );
                                }
                            }
                        }
                        Ok(None) | Err(LineReadError::Io(_)) => break LoopOutcome::Eof,
                        Err(LineReadError::LineTooLong) => {
                            break LoopOutcome::ScriptErr(ScriptError::new(
                                ScriptErrorCode::RuntimeError,
                                "script output line exceeded maximum allowed size",
                            ));
                        }
                    }
                }
            }
        };

        // Always terminate the whole process group and reap all tasks cleanly.
        watchdog_cancel.cancel();
        rpc_cancel.cancel();
        rpc_tasks.abort_all();
        while rpc_tasks.join_next().await.is_some() {}
        drop(reply_tx);

        let _status = handle.kill_tree().await;
        let _ = stdin_task.await;
        let stderr_tail = stderr_task.await.unwrap_or_default();
        let watchdog_triggered = if watchdog_active {
            if let Some(task) = watchdog_task {
                matches!(task.await, Ok(true))
            } else {
                false
            }
        } else {
            false
        };

        match outcome {
            LoopOutcome::Done => {
                let (columns, row_count, result_bytes, truncated) = rows.finish().await?;
                Ok(RunScriptAnswer {
                    columns,
                    row_count,
                    result_bytes,
                    truncated,
                    duration_ms: started.elapsed().as_millis() as u64,
                    fetch_count: fetch_count.load(Ordering::Relaxed),
                    query_count: query_count.load(Ordering::Relaxed),
                    logs_truncated,
                })
            }
            LoopOutcome::ScriptErr(err) => Err(err),
            LoopOutcome::Timeout => Err(ScriptError::new(
                ScriptErrorCode::Timeout,
                "script execution exceeded time limit",
            )),
            LoopOutcome::MemoryLimit => Err(ScriptError::new(
                ScriptErrorCode::MemoryLimit,
                "script exceeded memory limit",
            )),
            LoopOutcome::Cancelled => Err(ScriptError::new(
                ScriptErrorCode::Cancelled,
                "script execution cancelled",
            )),
            LoopOutcome::Eof => {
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

    #[allow(clippy::too_many_arguments)]
    fn spawn_fetch_rpc(
        &self,
        rpc_tasks: &mut JoinSet<()>,
        id: u64,
        params: Value,
        approved: Arc<ApprovedHosts>,
        budget: FetchBudget,
        fetch_count: Arc<AtomicU32>,
        deadline: Instant,
        cancel: CancellationToken,
        reply_tx: mpsc::Sender<RunnerReply>,
    ) {
        let fetcher = self.fetcher.clone();
        rpc_tasks.spawn(async move {
            let reply = match serde_json::from_value::<DenoFetchParams>(params) {
                Err(_) => RunnerReply {
                    id,
                    result: None,
                    error: Some(RunnerRpcError {
                        code: ScriptErrorCode::InvalidUrl.as_str(),
                        message: "invalid fetch arguments".to_owned(),
                    }),
                },
                Ok(parsed) => {
                    let body = if let Some(b64) = parsed.body_b64 {
                        match BASE64_STANDARD.decode(&b64) {
                            Ok(bytes) => Some(bytes),
                            Err(_) => {
                                let _ = reply_tx
                                    .send(RunnerReply {
                                        id,
                                        result: None,
                                        error: Some(RunnerRpcError {
                                            code: ScriptErrorCode::InvalidUrl.as_str(),
                                            message: "invalid request body encoding".to_owned(),
                                        }),
                                    })
                                    .await;
                                return;
                            }
                        }
                    } else {
                        parsed.body.map(String::into_bytes)
                    };
                    let req = FetchRequest {
                        url: parsed.url,
                        method: parsed.method,
                        headers: parsed.headers.into_iter().collect(),
                        body,
                    };
                    fetch_count.fetch_add(1, Ordering::Relaxed);
                    match fetcher
                        .fetch(req, &approved, &budget, deadline, &cancel)
                        .await
                    {
                        Ok(resp) => {
                            let mut hdrs = Map::new();
                            for (k, v) in resp.headers {
                                hdrs.insert(k, Value::String(v));
                            }
                            let body_b64 = BASE64_STANDARD.encode(&resp.body);
                            RunnerReply {
                                id,
                                result: Some(serde_json::json!({
                                    "status": resp.status,
                                    "url": resp.url,
                                    "headers": hdrs,
                                    "body_b64": body_b64,
                                })),
                                error: None,
                            }
                        }
                        Err(err) => {
                            let script_err = ScriptError::from(err);
                            RunnerReply {
                                id,
                                result: None,
                                error: Some(RunnerRpcError {
                                    code: script_err.code.as_str(),
                                    message: script_err.message,
                                }),
                            }
                        }
                    }
                }
            };
            let _ = reply_tx.send(reply).await;
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_query_rpc(
        &self,
        rpc_tasks: &mut JoinSet<()>,
        id: u64,
        project_id: uuid::Uuid,
        params: Value,
        query_count: Arc<AtomicU32>,
        max_queries: u32,
        cancel: CancellationToken,
        reply_tx: mpsc::Sender<RunnerReply>,
    ) {
        let queries = self.queries.clone();
        rpc_tasks.spawn(async move {
            let reply = match serde_json::from_value::<DenoQueryParams>(params) {
                Err(_) => RunnerReply {
                    id,
                    result: None,
                    error: Some(RunnerRpcError {
                        code: ScriptErrorCode::QueryFailed.as_str(),
                        message: "invalid query arguments".to_owned(),
                    }),
                },
                Ok(parsed) => {
                    let prev = query_count.try_update(Ordering::AcqRel, Ordering::Acquire, |c| {
                        (c < max_queries).then_some(c + 1)
                    });
                    if prev.is_err() {
                        RunnerReply {
                            id,
                            result: None,
                            error: Some(RunnerRpcError {
                                code: ScriptErrorCode::TooManyRequests.as_str(),
                                message: "query call limit exceeded".to_owned(),
                            }),
                        }
                    } else {
                        let call = QueryCall {
                            project_id,
                            name: parsed.name,
                            params: parsed.params,
                        };
                        match queries.execute(call, cancel).await {
                            Ok(res) => RunnerReply {
                                id,
                                result: Some(serde_json::json!({
                                    "columns": res.columns,
                                    "rows": res.rows,
                                    "truncated": res.truncated,
                                })),
                                error: None,
                            },
                            Err(err) => RunnerReply {
                                id,
                                result: None,
                                error: Some(RunnerRpcError {
                                    code: ScriptErrorCode::QueryFailed.as_str(),
                                    message: err.message,
                                }),
                            },
                        }
                    }
                }
            };
            let _ = reply_tx.send(reply).await;
        });
    }

    fn build_launch_spec(&self) -> LaunchSpec {
        let limits = &self.config.limits;
        let heap_mb = (limits.memory_bytes / (1024 * 1024)).max(16);
        let import_map = self.config.sandbox_dir.join("import_map.json");
        let harness = self.config.sandbox_dir.join("harness.ts");

        LaunchSpec {
            role: Role::ScriptSandbox,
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
                    Zeroizing::new("/nonexistent".to_owned()),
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

fn clip_utf8(input: &str, max_bytes: usize) -> String {
    if input.len() <= max_bytes {
        return input.to_owned();
    }
    let mut end = max_bytes;
    while !input.is_char_boundary(end) {
        end -= 1;
    }
    input[..end].to_owned()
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
    }
    if let Ok(dir) = std::env::var("D2D_SANDBOX_DIR")
        && !dir.trim().is_empty()
    {
        config.sandbox_dir = PathBuf::from(dir);
    }
    config
}

/// Helper for tests constructing `FeatureContext` without exercising scripts.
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

#[allow(dead_code)]
fn _path_check(p: &Path) -> bool {
    p.exists()
}
