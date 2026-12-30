use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use axum::http::StatusCode;
use data2dash_protocol::{
    Bytes, CallError, Failure, Item,
    files::PIECE_BYTES,
    queries::{CancelAnswer, CancelQuery, RunEnd, RunEvent, RunQuery},
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, oneshot};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{
    queries::{self, FinishQueryRun},
    types::{CutReasonDto, ParameterInfoDto, QueryRunChangedEvent, QueryRunState},
};
use crate::{error::ApiError, features::projects::ProjectPermission, state::AppState};

pub const MAX_OPEN_RUNS_PER_RUNNER: usize = 40;
pub const MAX_CONCURRENT_PAGE_READS: usize = 16;
const RUN_CALL_GRACE: Duration = Duration::from_secs(330);
const CANCEL_GRACE: Duration = Duration::from_secs(7);
const CANCEL_RPC_TIMEOUT: Duration = Duration::from_secs(7);
const LIVE_EVENT_INTERVAL: Duration = Duration::from_secs(1);

struct ActiveRun {
    user_id: Uuid,
    project_id: Uuid,
    source_id: Uuid,
    runner_id: Uuid,
    state: QueryRunState,
    position: Option<u32>,
    rows_ready: u64,
    cancel: CancellationToken,
}

#[derive(Default)]
struct RunsInner {
    active: HashMap<Uuid, ActiveRun>,
    runner_open_counts: HashMap<Uuid, usize>,
}

impl RunsInner {
    fn remove(&mut self, run_id: Uuid) -> Option<ActiveRun> {
        let removed = self.active.remove(&run_id)?;
        if let Some(count) = self.runner_open_counts.get_mut(&removed.runner_id) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                self.runner_open_counts.remove(&removed.runner_id);
            }
        }
        Some(removed)
    }
}

/// Tracks open query runs across the server for cancellation, live status snapshots,
/// per-runner capacity enforcement, and bounded result-page concurrency.
#[derive(Clone)]
pub struct QueryRuns {
    inner: Arc<Mutex<RunsInner>>,
    page_reads: Arc<Semaphore>,
}

impl Default for QueryRuns {
    fn default() -> Self {
        Self {
            inner: Arc::new(Mutex::new(RunsInner::default())),
            page_reads: Arc::new(Semaphore::new(MAX_CONCURRENT_PAGE_READS)),
        }
    }
}

pub struct RunReservation {
    runs: QueryRuns,
    run_id: Uuid,
    cancel: CancellationToken,
    armed: bool,
}

impl RunReservation {
    fn disarm(mut self) -> (Uuid, CancellationToken) {
        self.armed = false;
        (self.run_id, self.cancel.clone())
    }
}

impl Drop for RunReservation {
    fn drop(&mut self) {
        if self.armed {
            self.runs.release(self.run_id);
        }
    }
}

struct ActiveRunGuard {
    runs: QueryRuns,
    run_id: Uuid,
}

impl Drop for ActiveRunGuard {
    fn drop(&mut self) {
        self.runs.release(self.run_id);
    }
}

impl QueryRuns {
    pub fn reserve(
        &self,
        run_id: Uuid,
        user_id: Uuid,
        project_id: Uuid,
        source_id: Uuid,
        runner_id: Uuid,
    ) -> Result<RunReservation, ApiError> {
        let mut inner = self.lock();
        let current = inner
            .runner_open_counts
            .get(&runner_id)
            .copied()
            .unwrap_or(0);
        if current >= MAX_OPEN_RUNS_PER_RUNNER {
            return Err(ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "too_many_queries",
            ));
        }
        let cancel = CancellationToken::new();
        inner.active.insert(
            run_id,
            ActiveRun {
                user_id,
                project_id,
                source_id,
                runner_id,
                state: QueryRunState::Waiting,
                position: None,
                rows_ready: 0,
                cancel: cancel.clone(),
            },
        );
        *inner.runner_open_counts.entry(runner_id).or_default() += 1;
        Ok(RunReservation {
            runs: self.clone(),
            run_id,
            cancel,
            armed: true,
        })
    }

    pub fn try_acquire_page_read(&self) -> Result<OwnedSemaphorePermit, ApiError> {
        self.page_reads
            .clone()
            .try_acquire_owned()
            .map_err(|_| ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "overloaded"))
    }

    pub fn snapshot(&self, run_id: Uuid) -> Option<(Option<u32>, u64)> {
        self.lock()
            .active
            .get(&run_id)
            .map(|r| (r.position, r.rows_ready))
    }

    pub fn cancel_run(&self, run_id: Uuid) -> bool {
        let token = self.lock().active.get(&run_id).map(|r| r.cancel.clone());
        if let Some(token) = token {
            token.cancel();
            true
        } else {
            false
        }
    }

    pub fn cancel_project(&self, project_id: Uuid) {
        self.cancel_matching(|r| r.project_id == project_id);
    }

    pub fn cancel_project_user(&self, project_id: Uuid, user_id: Uuid) {
        self.cancel_matching(|r| r.project_id == project_id && r.user_id == user_id);
    }

    pub fn cancel_source(&self, source_id: Uuid) {
        self.cancel_matching(|r| r.source_id == source_id);
    }

    pub fn cancel_project_except_runner(&self, project_id: Uuid, keep_runner_id: Option<Uuid>) {
        self.cancel_matching(|r| r.project_id == project_id && Some(r.runner_id) != keep_runner_id);
    }

    pub fn cancel_user(&self, user_id: Uuid) {
        self.cancel_matching(|r| r.user_id == user_id);
    }

    pub fn cancel_runner(&self, runner_id: Uuid) {
        self.cancel_matching(|r| r.runner_id == runner_id);
    }

    fn cancel_matching(&self, predicate: impl Fn(&ActiveRun) -> bool) {
        let tokens: Vec<CancellationToken> = self
            .lock()
            .active
            .values()
            .filter(|r| predicate(r))
            .map(|r| r.cancel.clone())
            .collect();
        for token in tokens {
            token.cancel();
        }
    }

    fn update_progress(
        &self,
        run_id: Uuid,
        state: QueryRunState,
        position: Option<u32>,
        rows_ready: Option<u64>,
    ) -> Option<QueryRunChangedEvent> {
        let mut inner = self.lock();
        let entry = inner.active.get_mut(&run_id)?;
        entry.state = state;
        entry.position = position;
        if let Some(ready) = rows_ready {
            entry.rows_ready = ready;
        }
        Some(QueryRunChangedEvent {
            project_id: entry.project_id,
            run_id,
            state: entry.state,
            position: entry.position,
            rows_ready: entry.rows_ready,
        })
    }

    fn release(&self, run_id: Uuid) {
        self.lock().remove(run_id);
    }

    fn lock(&self) -> MutexGuard<'_, RunsInner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

pub fn spawn_run(
    state: AppState,
    runner_id: Uuid,
    req: RunQuery,
    plan_bytes: Bytes,
    reservation: RunReservation,
) {
    let (run_id, cancel_token) = reservation.disarm();
    let task_state = state.clone();
    state.connections.spawn(async move {
        let _guard = ActiveRunGuard {
            runs: task_state.query_runs.clone(),
            run_id,
        };
        execute_run(task_state, runner_id, req, plan_bytes, cancel_token).await;
    });
}

struct TerminalOutcome {
    state: QueryRunState,
    rows: u64,
    bytes: u64,
    cut: Option<CutReasonDto>,
    parameters: Vec<ParameterInfoDto>,
    error_code: Option<String>,
    error_message: Option<String>,
    error_line: Option<i32>,
    error_column: Option<i32>,
    elapsed_ms: Option<u64>,
}

impl TerminalOutcome {
    fn failed(code: &str, message: impl Into<String>) -> Self {
        Self {
            state: QueryRunState::Failed,
            rows: 0,
            bytes: 0,
            cut: None,
            parameters: Vec::new(),
            error_code: Some(code.to_owned()),
            error_message: Some(message.into()),
            error_line: None,
            error_column: None,
            elapsed_ms: None,
        }
    }

    fn cancelled() -> Self {
        Self {
            state: QueryRunState::Cancelled,
            rows: 0,
            bytes: 0,
            cut: None,
            parameters: Vec::new(),
            error_code: None,
            error_message: None,
            error_line: None,
            error_column: None,
            elapsed_ms: None,
        }
    }
}

async fn execute_run(
    state: AppState,
    runner_id: Uuid,
    req: RunQuery,
    plan_bytes: Bytes,
    cancel_token: CancellationToken,
) {
    let run_id = req.run_id;
    let project_id = req.project_id;
    let call_timeout = RUN_CALL_GRACE + Duration::from_secs(u64::from(req.timeout_secs));

    let call = match state.runners.call(runner_id, req, call_timeout).await {
        Ok(call) => call,
        Err(err) => {
            let outcome = map_call_error(err);
            finalize_run(&state, project_id, run_id, outcome).await;
            return;
        }
    };

    let piece_len = usize::try_from(PIECE_BYTES).unwrap_or(256 * 1024);
    let mut offset = 0usize;
    while offset < plan_bytes.len() {
        let end = (offset + piece_len).min(plan_bytes.len());
        if call.send(plan_bytes.slice(offset..end)).await.is_err() {
            break;
        }
        offset = end;
    }
    let _ = call.end_input().await;

    let mut last_live_at = Instant::now() - LIVE_EVENT_INTERVAL;
    let mut cancel_sent = false;
    let mut cancel_rx: Option<oneshot::Receiver<Result<CancelAnswer, CallError>>> = None;
    let mut cancel_deadline: Option<tokio::time::Instant> = None;

    let outcome = loop {
        let cancel_rpc_fut = async {
            match cancel_rx.as_mut() {
                Some(rx) => rx.await,
                None => std::future::pending().await,
            }
        };
        let cancel_timer_fut = async {
            match cancel_deadline {
                Some(deadline) => tokio::time::sleep_until(deadline).await,
                None => std::future::pending().await,
            }
        };

        tokio::select! {
            biased;
            () = state.shutdown.cancelled() => {
                drop(call);
                break TerminalOutcome::failed(
                    "server_restarted",
                    "The server restarted while the query was open.",
                );
            }
            () = cancel_token.cancelled(), if !cancel_sent => {
                cancel_sent = true;
                cancel_deadline = Some(tokio::time::Instant::now() + CANCEL_GRACE);
                let (tx, rx) = oneshot::channel();
                cancel_rx = Some(rx);
                let cancel_state = state.clone();
                tokio::spawn(async move {
                    let res = match cancel_state
                        .runners
                        .call(
                            runner_id,
                            CancelQuery { project_id, run_id },
                            CANCEL_RPC_TIMEOUT,
                        )
                        .await
                    {
                        Ok(c) => c.answer().await,
                        Err(err) => Err(err),
                    };
                    let _ = tx.send(res);
                });
            }
            res = cancel_rpc_fut => {
                cancel_rx = None;
                match res {
                    Ok(Ok(CancelAnswer { found: false })) => {
                        // Runner does not know the run; if no terminal answer is already waiting,
                        // drop the call and mark cancelled.
                        drop(call);
                        break TerminalOutcome::cancelled();
                    }
                    Ok(Err(CallError::Failed(failure))) if failure.code == "cancel_unconfirmed" => {
                        drop(call);
                        break TerminalOutcome::failed(
                            "cancel_unconfirmed",
                            "Could not confirm that the query stopped on the data source.",
                        );
                    }
                    _ => {}
                }
            }
            () = cancel_timer_fut => {
                drop(call);
                break TerminalOutcome::failed(
                    "cancel_unconfirmed",
                    "Could not confirm that the query stopped on the data source.",
                );
            }
            item = call.next() => {
                match item {
                    Ok(Some(Item::Event(ev))) => {
                        let event = match ev {
                            RunEvent::Waiting { position } => state.query_runs.update_progress(
                                run_id,
                                QueryRunState::Waiting,
                                Some(position),
                                None,
                            ),
                            RunEvent::Running => {
                                if let Err(error) = queries::mark_run_running(&state.db, run_id).await {
                                    tracing::warn!(%error, %run_id, "failed to mark query run running");
                                }
                                state.query_runs.update_progress(
                                    run_id,
                                    QueryRunState::Running,
                                    None,
                                    None,
                                )
                            }
                            RunEvent::Rows { ready } => state.query_runs.update_progress(
                                run_id,
                                QueryRunState::Running,
                                None,
                                Some(ready),
                            ),
                        };
                        if let Some(event) = event
                            && last_live_at.elapsed() >= LIVE_EVENT_INTERVAL
                        {
                            state
                                .live
                                .publish_project(
                                    &state.db,
                                    project_id,
                                    ProjectPermission::RunQueries,
                                    &event,
                                )
                                .await;
                            last_live_at = Instant::now();
                        }
                    }
                    Ok(Some(Item::Data(_))) => {}
                    Ok(None) => {
                        break match call.answer().await {
                            Ok(end) => map_run_end(end),
                            Err(err) => map_call_error(err),
                        };
                    }
                    Err(err) => {
                        drop(call);
                        break map_call_error(err);
                    }
                }
            }
        }
    };

    finalize_run(&state, project_id, run_id, outcome).await;
}

async fn finalize_run(state: &AppState, project_id: Uuid, run_id: Uuid, outcome: TerminalOutcome) {
    let rows_ready = outcome.rows;
    let final_state = outcome.state;
    let error_code_log = outcome.error_code.clone();
    let elapsed_ms_log = outcome.elapsed_ms;
    let row_count_log = outcome.rows;
    let byte_count_log = outcome.bytes;

    let transitioned = match queries::finish_run(
        &state.db,
        FinishQueryRun {
            id: run_id,
            project_id,
            state: outcome.state,
            row_count: outcome.rows,
            byte_count: outcome.bytes,
            cut: outcome.cut.map(CutReasonDto::as_str),
            parameters: &outcome.parameters,
            error_code: outcome.error_code.as_deref(),
            error_message: outcome.error_message.as_deref(),
            error_line: outcome.error_line,
            error_column: outcome.error_column,
            elapsed_ms: outcome.elapsed_ms,
        },
    )
    .await
    {
        Ok(changed) => changed,
        Err(error) => {
            tracing::error!(%error, %run_id, %project_id, "failed to record finished query run");
            false
        }
    };

    state.query_runs.release(run_id);

    if transitioned {
        tracing::info!(
            %run_id,
            %project_id,
            state = final_state.as_str(),
            error_code = error_code_log.as_deref().unwrap_or(""),
            elapsed_ms = ?elapsed_ms_log,
            row_count = row_count_log,
            byte_count = byte_count_log,
            "query run finished"
        );
        state
            .live
            .publish_project(
                &state.db,
                project_id,
                ProjectPermission::RunQueries,
                &QueryRunChangedEvent {
                    project_id,
                    run_id,
                    state: final_state,
                    position: None,
                    rows_ready,
                },
            )
            .await;
    }
}

fn map_run_end(end: RunEnd) -> TerminalOutcome {
    let parameters = end.parameters.into_iter().map(Into::into).collect();
    let (error_code, error_message, error_line, error_column) = match end.error {
        Some(err) => {
            let code = match err.code.as_str() {
                "queue_full" => "too_many_queries".to_owned(),
                "shutting_down" => "runner_offline".to_owned(),
                _ => err.code,
            };
            let (line, col) = match err.position {
                Some(pos) => (i32::try_from(pos.line).ok(), i32::try_from(pos.column).ok()),
                None => (None, None),
            };
            (Some(code), Some(err.message), line, col)
        }
        None => (None, None, None, None),
    };

    TerminalOutcome {
        state: end.state.into(),
        rows: end.rows,
        bytes: end.bytes,
        cut: end.cut.map(Into::into),
        parameters,
        error_code,
        error_message,
        error_line,
        error_column,
        elapsed_ms: Some(end.elapsed_ms),
    }
}

fn map_call_error(err: CallError) -> TerminalOutcome {
    match err {
        CallError::Disconnected => {
            TerminalOutcome::failed("runner_offline", "The runner is offline.")
        }
        CallError::Busy | CallError::TooSlow => {
            TerminalOutcome::failed("runner_busy", "The runner is busy.")
        }
        CallError::DeadlineExceeded => {
            TerminalOutcome::failed("runner_timeout", "The runner took too long to answer.")
        }
        CallError::TooLarge => {
            TerminalOutcome::failed("invalid_request", "The query request is too large.")
        }
        CallError::InvalidAnswer => {
            TerminalOutcome::failed("runner_error", "The runner sent an invalid answer.")
        }
        CallError::Failed(failure) => match failure.code.as_str() {
            Failure::UNKNOWN_KIND => {
                TerminalOutcome::failed("runner_outdated", "The runner is too old for this.")
            }
            Failure::DEADLINE_EXCEEDED => {
                TerminalOutcome::failed("runner_timeout", "The runner took too long to answer.")
            }
            Failure::OVERLOADED => TerminalOutcome::failed("runner_busy", "The runner is busy."),
            "query_plan_too_large" => {
                TerminalOutcome::failed("invalid_request", "The query plan is too large.")
            }
            "cancel_unconfirmed" => TerminalOutcome::failed(
                "cancel_unconfirmed",
                "Could not confirm that the query stopped on the data source.",
            ),
            _ => {
                tracing::warn!(code = %failure.code, "runner failed query call");
                TerminalOutcome::failed("runner_error", "The runner could not run this query.")
            }
        },
    }
}
