//! Per-run script IPC session loop with non-blocking reply queue and blocking row parsing.

use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering},
};

use base64::{Engine as _, prelude::BASE64_STANDARD};
use bytes::Bytes;
use data2dash_protocol::scripts::{RunScriptAnswer, ScriptErrorCode, ScriptEvent, ScriptLogEntry};
use serde_json::{Map, Value, value::RawValue};
use tokio::{
    process::ChildStdout,
    sync::{Notify, mpsc},
    task::JoinSet,
    time::Instant,
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{
    ScriptLimits,
    error::{ScriptError, sanitize_user_message},
    ipc::{
        BoundedLineReader, DenoFetchParams, DenoQueryParams, DenoStdoutFrame, LineReadError,
        MAX_IPC_LINE_BYTES, MAX_JSON_DEPTH, MAX_UNFRAMED_STDOUT_BYTES, RunnerReply, RunnerRpcError,
        check_json_depth, parse_log_level, parse_script_error_code,
    },
    query::{QueryCall, SavedQueryExecutor},
    rows::{RowCollector, ingest_raw_array_blocking},
};
use crate::net::{ApprovedHosts, FetchBudget, FetchRequest, SafeFetcher};

const MAX_INFLIGHT_RPCS: usize = 16;
const MAX_INFLIGHT_FETCHES: usize = 4;
/// Total bytes allowed in queued replies waiting for Deno to read stdin (32 MiB).
pub const MAX_QUEUED_REPLY_BYTES: usize = 32 * 1024 * 1024;

pub struct QueuedReply {
    pub line: Vec<u8>,
    pub bytes: usize,
}

#[derive(Clone)]
pub struct ReplyQueue {
    tx: mpsc::Sender<QueuedReply>,
    queued_bytes: Arc<AtomicUsize>,
    overflow: Arc<Notify>,
}

impl ReplyQueue {
    #[must_use]
    pub fn new(
        tx: mpsc::Sender<QueuedReply>,
        queued_bytes: Arc<AtomicUsize>,
        overflow: Arc<Notify>,
    ) -> Self {
        Self {
            tx,
            queued_bytes,
            overflow,
        }
    }

    pub fn try_push(&self, reply: RunnerReply) -> bool {
        let Ok(mut line) = serde_json::to_vec(&reply) else {
            self.overflow.notify_one();
            return false;
        };
        line.push(b'\n');
        let bytes = line.len();
        if self
            .queued_bytes
            .try_update(Ordering::AcqRel, Ordering::Acquire, |cur| {
                cur.checked_add(bytes)
                    .filter(|&next| next <= MAX_QUEUED_REPLY_BYTES)
            })
            .is_err()
        {
            self.overflow.notify_one();
            return false;
        }
        if self.tx.try_send(QueuedReply { line, bytes }).is_err() {
            self.queued_bytes.fetch_sub(bytes, Ordering::AcqRel);
            self.overflow.notify_one();
            return false;
        }
        true
    }
}

struct InflightGuard(Arc<AtomicUsize>);

impl Drop for InflightGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

pub enum SessionFailure {
    Script(ScriptError),
    Eof,
}

pub struct SessionParams<'a> {
    pub project_id: Uuid,
    pub nonce: &'a str,
    pub sandbox_dir: &'a std::path::Path,
    pub deno_bin: &'a std::path::Path,
    pub limits: &'a ScriptLimits,
    pub started: Instant,
    pub deadline: Instant,
    pub approved: Arc<ApprovedHosts>,
    pub fetcher: Arc<SafeFetcher>,
    pub queries: Arc<dyn SavedQueryExecutor>,
    pub stdout: ChildStdout,
    pub events_tx: mpsc::Sender<ScriptEvent>,
    pub rows_tx: mpsc::Sender<Bytes>,
    pub reply_queue: ReplyQueue,
    pub overflow_notify: Arc<Notify>,
    pub rpc_cancel: CancellationToken,
    pub aborted: Arc<AtomicBool>,
}

pub async fn run_session(params: SessionParams<'_>) -> Result<RunScriptAnswer, SessionFailure> {
    let SessionParams {
        project_id,
        nonce,
        sandbox_dir,
        deno_bin,
        limits,
        started,
        deadline,
        approved,
        fetcher,
        queries,
        stdout,
        events_tx,
        rows_tx,
        reply_queue,
        overflow_notify,
        rpc_cancel,
        aborted,
    } = params;

    let mut rpc_tasks = JoinSet::new();
    let inflight_fetches = Arc::new(AtomicUsize::new(0));
    let fetch_budget = FetchBudget::new(
        limits.max_fetch_requests,
        limits.max_redirects,
        limits.max_fetch_response_bytes,
        limits.max_fetch_request_bytes,
    );
    let fetch_count = Arc::new(AtomicU32::new(0));
    let query_count = Arc::new(AtomicU32::new(0));
    let mut rows = RowCollector::new(limits.max_result_rows, limits.max_result_bytes);

    let mut log_entries = 0usize;
    let mut log_bytes = 0usize;
    let mut logs_truncated = false;
    let mut unframed_bytes = 0usize;

    let mut reader = BoundedLineReader::new(stdout, MAX_IPC_LINE_BYTES);
    let nonce_prefix = format!("{nonce} ");

    loop {
        tokio::select! {
            () = overflow_notify.notified() => {
                return Err(SessionFailure::Script(ScriptError::new(
                    ScriptErrorCode::RuntimeError,
                    "script stopped reading responses",
                )));
            }
            Some(joined) = rpc_tasks.join_next(), if !rpc_tasks.is_empty() => {
                if joined.is_err() {
                    return Err(SessionFailure::Script(ScriptError::new(
                        ScriptErrorCode::Internal,
                        "sandbox request handler failed",
                    )));
                }
            }
            line_res = reader.next_line() => {
                match line_res {
                    Ok(Some(line)) => {
                        let Some(json_part) = line.strip_prefix(&nonce_prefix) else {
                            unframed_bytes = unframed_bytes.saturating_add(line.len() + 1);
                            if unframed_bytes > MAX_UNFRAMED_STDOUT_BYTES {
                                return Err(SessionFailure::Script(ScriptError::new(
                                    ScriptErrorCode::RuntimeError,
                                    "script produced excessive stdout output",
                                )));
                            }
                            continue;
                        };

                        if !check_json_depth(json_part.as_bytes(), MAX_JSON_DEPTH + 4) {
                            return Err(SessionFailure::Script(ScriptError::new(
                                ScriptErrorCode::InvalidReturn,
                                "script output exceeded maximum nesting depth",
                            )));
                        }

                        let Some(frame) = DenoStdoutFrame::parse(json_part) else {
                            return Err(SessionFailure::Script(ScriptError::new(
                                ScriptErrorCode::RuntimeError,
                                "script emitted an invalid protocol message",
                            )));
                        };

                        match frame {
                            DenoStdoutFrame::Log { level, message } => {
                                if log_entries >= limits.max_log_entries
                                    || log_bytes >= limits.max_log_bytes
                                {
                                    logs_truncated = true;
                                    continue;
                                }
                                let sanitized = sanitize_user_message(&message, nonce, sandbox_dir, deno_bin);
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
                                match events_tx.try_send(ScriptEvent::Log(entry)) {
                                    Ok(()) => {}
                                    Err(mpsc::error::TrySendError::Full(_)) => {
                                        logs_truncated = true;
                                    }
                                    Err(mpsc::error::TrySendError::Closed(_)) => {
                                        return Err(SessionFailure::Script(ScriptError::new(
                                            ScriptErrorCode::Cancelled,
                                            "script cancelled",
                                        )));
                                    }
                                }
                            }
                            DenoStdoutFrame::Req { id, method, params } => {
                                if rpc_tasks.len() >= MAX_INFLIGHT_RPCS {
                                    if !reply_queue.try_push(RunnerReply {
                                        id,
                                        result: None,
                                        error: Some(RunnerRpcError {
                                            code: ScriptErrorCode::TooManyRequests.as_str(),
                                            message: "too many concurrent requests in flight".to_owned(),
                                        }),
                                    }) {
                                        return Err(SessionFailure::Script(ScriptError::new(
                                            ScriptErrorCode::RuntimeError,
                                            "script stopped reading responses",
                                        )));
                                    }
                                    continue;
                                }
                                match method.as_str() {
                                    "fetch" => {
                                        if inflight_fetches
                                            .try_update(Ordering::AcqRel, Ordering::Acquire, |cur| {
                                                (cur < MAX_INFLIGHT_FETCHES).then_some(cur + 1)
                                            })
                                            .is_err()
                                        {
                                            let _ = reply_queue.try_push(RunnerReply {
                                                id,
                                                result: None,
                                                error: Some(RunnerRpcError {
                                                    code: ScriptErrorCode::TooManyRequests.as_str(),
                                                    message: "too many concurrent fetch requests".to_owned(),
                                                }),
                                            });
                                            continue;
                                        }
                                        spawn_fetch_rpc(
                                            &mut rpc_tasks,
                                            id,
                                            params,
                                            fetcher.clone(),
                                            approved.clone(),
                                            fetch_budget.clone(),
                                            fetch_count.clone(),
                                            inflight_fetches.clone(),
                                            deadline,
                                            rpc_cancel.clone(),
                                            reply_queue.clone(),
                                        );
                                    }
                                    "query" => {
                                        spawn_query_rpc(
                                            &mut rpc_tasks,
                                            id,
                                            project_id,
                                            params,
                                            queries.clone(),
                                            query_count.clone(),
                                            limits.max_query_calls,
                                            rpc_cancel.clone(),
                                            reply_queue.clone(),
                                        );
                                    }
                                    _ => {
                                        let _ = reply_queue.try_push(RunnerReply {
                                            id,
                                            result: None,
                                            error: Some(RunnerRpcError {
                                                code: ScriptErrorCode::PermissionDenied.as_str(),
                                                message: "unsupported sandbox RPC method".to_owned(),
                                            }),
                                        });
                                    }
                                }
                            }
                            DenoStdoutFrame::RowChunk { rows: raw_rows } => {
                                let (next_rows, res) =
                                    ingest_raw_array_blocking(rows, raw_rows, aborted.clone()).await;
                                rows = next_rows;
                                let chunks = res.map_err(SessionFailure::Script)?;
                                for chunk in chunks {
                                    rows_tx.send(chunk).await.map_err(|_| {
                                        SessionFailure::Script(ScriptError::new(
                                            ScriptErrorCode::Cancelled,
                                            "script cancelled",
                                        ))
                                    })?;
                                }
                            }
                            DenoStdoutFrame::Done {
                                rows: inline_rows,
                                truncated,
                            } => {
                                if let Some(raw_rows) = inline_rows {
                                    let (next_rows, res) =
                                        ingest_raw_array_blocking(rows, raw_rows, aborted.clone())
                                            .await;
                                    rows = next_rows;
                                    let chunks = res.map_err(SessionFailure::Script)?;
                                    for chunk in chunks {
                                        rows_tx.send(chunk).await.map_err(|_| {
                                            SessionFailure::Script(ScriptError::new(
                                                ScriptErrorCode::Cancelled,
                                                "script cancelled",
                                            ))
                                        })?;
                                    }
                                }
                                if truncated {
                                    rows.mark_truncated();
                                }
                                let (final_chunks, columns, row_count, result_bytes, final_truncated) =
                                    rows.finish();
                                for chunk in final_chunks {
                                    rows_tx.send(chunk).await.map_err(|_| {
                                        SessionFailure::Script(ScriptError::new(
                                            ScriptErrorCode::Cancelled,
                                            "script cancelled",
                                        ))
                                    })?;
                                }
                                return Ok(RunScriptAnswer {
                                    columns,
                                    row_count,
                                    result_bytes,
                                    truncated: final_truncated,
                                    duration_ms: started.elapsed().as_millis() as u64,
                                    fetch_count: fetch_count.load(Ordering::Relaxed),
                                    query_count: query_count.load(Ordering::Relaxed),
                                    logs_truncated,
                                });
                            }
                            DenoStdoutFrame::Error {
                                code,
                                message,
                                line,
                                column,
                            } => {
                                let clean = sanitize_user_message(&message, nonce, sandbox_dir, deno_bin);
                                let position = match (line, column) {
                                    (Some(l), Some(c)) if l > 0 && c > 0 => {
                                        Some(data2dash_protocol::sources::ErrorPosition {
                                            line: l,
                                            column: c,
                                        })
                                    }
                                    _ => None,
                                };
                                return Err(SessionFailure::Script(
                                    ScriptError::new(parse_script_error_code(&code), clean)
                                        .with_position(position),
                                ));
                            }
                        }
                    }
                    Ok(None) | Err(LineReadError::Io(_)) => return Err(SessionFailure::Eof),
                    Err(LineReadError::LineTooLong) => {
                        return Err(SessionFailure::Script(ScriptError::new(
                            ScriptErrorCode::RuntimeError,
                            "script output line exceeded maximum allowed size",
                        )));
                    }
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn spawn_fetch_rpc(
    rpc_tasks: &mut JoinSet<()>,
    id: u64,
    raw_params: Option<Box<RawValue>>,
    fetcher: Arc<SafeFetcher>,
    approved: Arc<ApprovedHosts>,
    budget: FetchBudget,
    fetch_count: Arc<AtomicU32>,
    inflight_fetches: Arc<AtomicUsize>,
    deadline: Instant,
    cancel: CancellationToken,
    reply_queue: ReplyQueue,
) {
    rpc_tasks.spawn(async move {
        let _guard = InflightGuard(inflight_fetches);
        let parsed = raw_params
            .as_deref()
            .ok_or(())
            .and_then(|raw| serde_json::from_str::<DenoFetchParams>(raw.get()).map_err(|_| ()));
        let reply = match parsed {
            Err(()) => RunnerReply {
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
                            let _ = reply_queue.try_push(RunnerReply {
                                id,
                                result: None,
                                error: Some(RunnerRpcError {
                                    code: ScriptErrorCode::InvalidUrl.as_str(),
                                    message: "invalid request body encoding".to_owned(),
                                }),
                            });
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
        let _ = reply_queue.try_push(reply);
    });
}

#[allow(clippy::too_many_arguments)]
fn spawn_query_rpc(
    rpc_tasks: &mut JoinSet<()>,
    id: u64,
    project_id: Uuid,
    raw_params: Option<Box<RawValue>>,
    queries: Arc<dyn SavedQueryExecutor>,
    query_count: Arc<AtomicU32>,
    max_queries: u32,
    cancel: CancellationToken,
    reply_queue: ReplyQueue,
) {
    rpc_tasks.spawn(async move {
        let parsed = raw_params
            .as_deref()
            .ok_or(())
            .and_then(|raw| serde_json::from_str::<DenoQueryParams>(raw.get()).map_err(|_| ()));
        let reply = match parsed {
            Err(()) => RunnerReply {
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
        let _ = reply_queue.try_push(reply);
    });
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
