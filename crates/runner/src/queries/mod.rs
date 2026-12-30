//! Query execution engine, queue scheduling, parameter binding, and result storage.

pub mod params;
pub mod schedule;
pub mod sink;
pub mod store;

use std::{
    collections::{HashMap, VecDeque},
    fmt,
    pin::pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use data2dash_protocol::{
    queries::{
        CutReason, EndState, MAX_QUERY_TIMEOUT_SECS, MIN_QUERY_TIMEOUT_SECS, ParameterInfo, RunEnd,
        RunError, RunEvent, RunOwner,
    },
    sources::ConnectorErrorCode,
};
use serde_json::Value;
use tokio::sync::{Notify, broadcast, watch};
use uuid::Uuid;

use crate::{
    connectors::{Connector, ConnectorContext, ConnectorError, QueryRequest, SecretMap},
    projects::ProjectDir,
};

use self::{
    params::BoundQuery,
    schedule::{
        CancelReason, EnqueueRejection, RunningGuard, Scheduler, SubmitOutcome, WaitOutcome,
    },
    sink::{FileResultSink, SinkProgress},
    store::{OpenedPage, ResultStore, StoreError},
};

pub const QUEUE_TIMEOUT: Duration = Duration::from_secs(300);
pub const CANCEL_CONFIRM_GRACE: Duration = Duration::from_secs(5);
pub const WAITING_EVENT_THROTTLE: Duration = Duration::from_secs(1);
pub const ROWS_EVENT_THROTTLE: Duration = Duration::from_millis(500);
pub const MAX_RUN_ROWS: u32 = 1_000_000;
pub const MAX_RUN_BYTES: u64 = 100 * 1024 * 1024;
const MAX_FINISHED_RUN_CACHE: usize = 4096;

/// Resolved connector and bound query inputs passed into [`Engine::submit`].
pub struct RunSource {
    pub connector: Arc<dyn Connector>,
    pub source_id: Option<Uuid>,
    pub config: Value,
    pub secrets: SecretMap,
    pub project_dir: Option<ProjectDir>,
    pub query: BoundQuery,
}

impl fmt::Debug for RunSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RunSource")
            .field("kind", &self.connector.descriptor().kind)
            .field("source_id", &self.source_id)
            .field("config", &"[REDACTED]")
            .field("secrets", &"[REDACTED]")
            .field("params_count", &self.query.info.len())
            .finish()
    }
}

/// Complete validated specification for one query execution.
pub struct RunSpec {
    pub run_id: Uuid,
    pub project_id: Uuid,
    pub owner: RunOwner,
    pub timeout_secs: u32,
    pub max_rows: u32,
    pub max_bytes: u64,
    pub source: RunSource,
}

impl fmt::Debug for RunSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RunSpec")
            .field("run_id", &self.run_id)
            .field("project_id", &self.project_id)
            .field("owner", &self.owner)
            .field("timeout_secs", &self.timeout_secs)
            .field("max_rows", &self.max_rows)
            .field("max_bytes", &self.max_bytes)
            .field("source", &self.source)
            .finish()
    }
}

struct RunState {
    project_id: Uuid,
    events_tx: broadcast::Sender<RunEvent>,
    ended_tx: watch::Sender<Option<RunEnd>>,
}

struct EngineInner {
    scheduler: Scheduler,
    store: ResultStore,
    runs: Mutex<HashMap<Uuid, Arc<RunState>>>,
    finished_order: Mutex<VecDeque<Uuid>>,
    active_tasks: AtomicUsize,
    drain_notify: Notify,
}

impl EngineInner {
    fn record_finished(&self, run_id: Uuid) {
        let mut order = self
            .finished_order
            .lock()
            .expect("finished_order mutex poisoned");
        order.push_back(run_id);
        if order.len() > MAX_FINISHED_RUN_CACHE {
            let mut runs = self.runs.lock().expect("engine runs mutex poisoned");
            while order.len() > MAX_FINISHED_RUN_CACHE {
                if let Some(old_id) = order.pop_front() {
                    let is_finished = runs
                        .get(&old_id)
                        .is_some_and(|st| st.ended_tx.borrow().is_some());
                    if is_finished {
                        runs.remove(&old_id);
                    }
                }
            }
        }
    }
}

/// Outcome of requesting cancellation and waiting for the database query to settle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CancelOutcome {
    NotFound,
    Confirmed,
    Unconfirmed,
}

/// Separate receiver for streaming `RunEvent`s from a [`RunHandle`].
pub struct RunEvents {
    events_rx: broadcast::Receiver<RunEvent>,
}

impl RunEvents {
    pub async fn next_event(&mut self) -> Option<RunEvent> {
        loop {
            match self.events_rx.recv().await {
                Ok(ev) => return Some(ev),
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => return None,
            }
        }
    }

    pub fn try_next_event(&mut self) -> Option<RunEvent> {
        loop {
            match self.events_rx.try_recv() {
                Ok(ev) => return Some(ev),
                Err(broadcast::error::TryRecvError::Lagged(_)) => continue,
                Err(
                    broadcast::error::TryRecvError::Empty | broadcast::error::TryRecvError::Closed,
                ) => return None,
            }
        }
    }
}

/// Separate receiver for awaiting the terminal [`RunEnd`] of a [`RunHandle`].
pub struct RunWaiter {
    ended_rx: watch::Receiver<Option<RunEnd>>,
}

impl RunWaiter {
    pub async fn wait_end(&mut self) -> RunEnd {
        if let Some(end) = self.ended_rx.borrow().clone() {
            return end;
        }
        loop {
            if self.ended_rx.changed().await.is_err() {
                return self.ended_rx.borrow().clone().unwrap_or_else(|| RunEnd {
                    state: EndState::Failed,
                    rows: 0,
                    bytes: 0,
                    elapsed_ms: 0,
                    cut: None,
                    parameters: Vec::new(),
                    error: Some(RunError {
                        code: "internal_error".to_owned(),
                        message: "query run state lost".to_owned(),
                        position: None,
                    }),
                });
            }
            if let Some(end) = self.ended_rx.borrow().clone() {
                return end;
            }
        }
    }
}

/// Handle to a submitted or deduplicated query run.
///
/// Dropping a `RunHandle` does **not** cancel the query; call [`Engine::cancel`] explicitly to
/// cancel.
pub struct RunHandle {
    run_id: Uuid,
    events_rx: broadcast::Receiver<RunEvent>,
    ended_rx: watch::Receiver<Option<RunEnd>>,
}

impl RunHandle {
    #[must_use]
    pub fn run_id(&self) -> Uuid {
        self.run_id
    }

    #[must_use]
    pub fn split(self) -> (RunEvents, RunWaiter) {
        (
            RunEvents {
                events_rx: self.events_rx,
            },
            RunWaiter {
                ended_rx: self.ended_rx,
            },
        )
    }

    pub async fn next_event(&mut self) -> Option<RunEvent> {
        loop {
            match self.events_rx.recv().await {
                Ok(ev) => return Some(ev),
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => return None,
            }
        }
    }

    pub fn try_next_event(&mut self) -> Option<RunEvent> {
        loop {
            match self.events_rx.try_recv() {
                Ok(ev) => return Some(ev),
                Err(broadcast::error::TryRecvError::Lagged(_)) => continue,
                Err(
                    broadcast::error::TryRecvError::Empty | broadcast::error::TryRecvError::Closed,
                ) => return None,
            }
        }
    }

    #[must_use]
    pub fn try_end(&self) -> Option<RunEnd> {
        self.ended_rx.borrow().clone()
    }

    pub async fn wait_end(&mut self) -> RunEnd {
        if let Some(end) = self.ended_rx.borrow().clone() {
            return end;
        }
        loop {
            if self.ended_rx.changed().await.is_err() {
                return self.ended_rx.borrow().clone().unwrap_or_else(|| RunEnd {
                    state: EndState::Failed,
                    rows: 0,
                    bytes: 0,
                    elapsed_ms: 0,
                    cut: None,
                    parameters: Vec::new(),
                    error: Some(RunError {
                        code: "internal_error".to_owned(),
                        message: "query run state lost".to_owned(),
                        position: None,
                    }),
                });
            }
            if let Some(end) = self.ended_rx.borrow().clone() {
                return end;
            }
        }
    }
}

/// Query execution engine coordinating scheduling, execution, timeouts, cancellation, and result
/// file storage.
#[derive(Clone)]
pub struct Engine {
    inner: Arc<EngineInner>,
}

impl fmt::Debug for Engine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Engine").finish_non_exhaustive()
    }
}

impl Engine {
    #[must_use]
    pub fn new(store: ResultStore) -> Self {
        Self {
            inner: Arc::new(EngineInner {
                scheduler: Scheduler::new(),
                store,
                runs: Mutex::new(HashMap::new()),
                finished_order: Mutex::new(VecDeque::new()),
                active_tasks: AtomicUsize::new(0),
                drain_notify: Notify::new(),
            }),
        }
    }

    pub fn open(results_dir: impl Into<std::path::PathBuf>) -> Result<Self, StoreError> {
        Ok(Self::new(ResultStore::open(results_dir)?))
    }

    #[must_use]
    pub fn store(&self) -> &ResultStore {
        &self.inner.store
    }

    #[cfg(test)]
    pub(crate) fn scheduler(&self) -> &Scheduler {
        &self.inner.scheduler
    }

    /// Submits a query run, or joins the existing run if `spec.run_id` was already submitted for
    /// the same `spec.project_id`.
    pub fn submit(&self, spec: RunSpec) -> Result<RunHandle, RunError> {
        if !(MIN_QUERY_TIMEOUT_SECS..=MAX_QUERY_TIMEOUT_SECS).contains(&spec.timeout_secs) {
            return Err(RunError {
                code: "invalid_argument".to_owned(),
                message: format!(
                    "timeout_secs must be between {MIN_QUERY_TIMEOUT_SECS} and {MAX_QUERY_TIMEOUT_SECS}"
                ),
                position: None,
            });
        }
        if spec.max_rows == 0
            || spec.max_rows > MAX_RUN_ROWS
            || spec.max_bytes == 0
            || spec.max_bytes > MAX_RUN_BYTES
        {
            return Err(RunError {
                code: "invalid_argument".to_owned(),
                message: format!(
                    "max_rows must be 1..={MAX_RUN_ROWS} and max_bytes must be 1..={MAX_RUN_BYTES}"
                ),
                position: None,
            });
        }

        let (state, submit_outcome) = {
            let mut runs = self.inner.runs.lock().expect("engine runs mutex poisoned");
            if let Some(existing) = runs.get(&spec.run_id) {
                if existing.project_id != spec.project_id {
                    return Err(RunError {
                        code: "invalid_argument".to_owned(),
                        message: "run_id does not belong to this project".to_owned(),
                        position: None,
                    });
                }
                return Ok(RunHandle {
                    run_id: spec.run_id,
                    events_rx: existing.events_tx.subscribe(),
                    ended_rx: existing.ended_tx.subscribe(),
                });
            }

            let outcome = match self.inner.scheduler.submit(
                spec.run_id,
                spec.project_id,
                spec.owner,
                spec.source.connector.uses_worker(),
            ) {
                Ok(outcome) => outcome,
                Err(EnqueueRejection::ShuttingDown) => {
                    return Err(RunError {
                        code: "shutting_down".to_owned(),
                        message: "runner is shutting down".to_owned(),
                        position: None,
                    });
                }
                Err(EnqueueRejection::QueueFull(msg)) => {
                    return Err(RunError {
                        code: "queue_full".to_owned(),
                        message: msg.to_owned(),
                        position: None,
                    });
                }
            };

            let (events_tx, _) = broadcast::channel(64);
            let (ended_tx, _) = watch::channel(None);
            let state = Arc::new(RunState {
                project_id: spec.project_id,
                events_tx,
                ended_tx,
            });
            runs.insert(spec.run_id, Arc::clone(&state));
            (state, outcome)
        };

        // Subscribe before spawning so the caller never misses Waiting / Running / Rows events.
        let handle = RunHandle {
            run_id: spec.run_id,
            events_rx: state.events_tx.subscribe(),
            ended_rx: state.ended_tx.subscribe(),
        };

        let submitted_at = tokio::time::Instant::now();
        let task_guard = ActiveTaskGuard::new(Arc::clone(&self.inner));
        let inner = Arc::clone(&self.inner);
        let state_bg = Arc::clone(&state);
        tokio::spawn(async move {
            let _task_guard = task_guard;
            run_supervisor(inner, spec, state_bg, submit_outcome, submitted_at).await;
        });

        Ok(handle)
    }

    /// Cancels a waiting or running query owned by `project_id`.
    #[must_use]
    pub fn cancel(&self, project_id: Uuid, run_id: Uuid) -> bool {
        self.inner
            .scheduler
            .cancel(project_id, run_id, CancelReason::User)
    }

    /// Cancels a waiting or running query owned by `project_id` and waits until the database
    /// query has settled (or the confirmation grace period expires).
    pub async fn cancel_and_wait(&self, project_id: Uuid, run_id: Uuid) -> CancelOutcome {
        let mut ended_rx = {
            let runs = self.inner.runs.lock().expect("engine runs mutex poisoned");
            let Some(state) = runs.get(&run_id) else {
                return CancelOutcome::NotFound;
            };
            if state.project_id != project_id {
                return CancelOutcome::NotFound;
            }
            state.ended_tx.subscribe()
        };

        if !self.cancel(project_id, run_id) {
            return CancelOutcome::NotFound;
        }

        let wait_fut = async {
            loop {
                if let Some(end) = ended_rx.borrow().as_ref() {
                    return if end
                        .error
                        .as_ref()
                        .is_some_and(|e| e.code == "cancel_unconfirmed")
                    {
                        CancelOutcome::Unconfirmed
                    } else {
                        CancelOutcome::Confirmed
                    };
                }
                if ended_rx.changed().await.is_err() {
                    return CancelOutcome::Confirmed;
                }
            }
        };

        match tokio::time::timeout(CANCEL_CONFIRM_GRACE + Duration::from_secs(1), wait_fut).await {
            Ok(outcome) => outcome,
            Err(_) => CancelOutcome::Unconfirmed,
        }
    }

    pub fn open_page(
        &self,
        project_id: Uuid,
        run_id: Uuid,
        offset: u64,
        limit: u32,
    ) -> Result<OpenedPage, StoreError> {
        self.inner
            .store
            .open_page(project_id, run_id, offset, limit)
    }

    /// Immediately stops admitting new queries and triggers cancellation for all waiting and
    /// running queries.
    pub fn begin_shutdown(&self) {
        let _ = self.inner.scheduler.shutdown_all();
    }

    /// Waits up to `wait` for active query tasks to finish cancelling.
    pub async fn wait_drained(&self, wait: Duration) {
        let _ = tokio::time::timeout(wait, async {
            loop {
                let notified = self.inner.drain_notify.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                if self.inner.active_tasks.load(Ordering::Acquire) == 0 {
                    return;
                }
                notified.await;
            }
        })
        .await;
    }

    /// Cancels all waiting and running queries and waits up to `wait` for active database work
    /// to confirm termination.
    pub async fn shutdown(&self, wait: Duration) {
        self.begin_shutdown();
        self.wait_drained(wait).await;
    }
}

struct ActiveTaskGuard {
    inner: Arc<EngineInner>,
}

impl ActiveTaskGuard {
    fn new(inner: Arc<EngineInner>) -> Self {
        inner.active_tasks.fetch_add(1, Ordering::AcqRel);
        Self { inner }
    }
}

impl Drop for ActiveTaskGuard {
    fn drop(&mut self) {
        if self.inner.active_tasks.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.inner.drain_notify.notify_waiters();
        }
    }
}

#[allow(clippy::too_many_lines)]
async fn run_supervisor(
    inner: Arc<EngineInner>,
    spec: RunSpec,
    state: Arc<RunState>,
    submit_outcome: SubmitOutcome,
    submitted_at: tokio::time::Instant,
) {
    let run_id = spec.run_id;
    let project_id = spec.project_id;
    let param_info = spec.source.query.info.clone();

    let mut started_guard: Option<RunningGuard> = match submit_outcome {
        SubmitOutcome::Started(guard) => Some(guard),
        SubmitOutcome::Waiting {
            initial_position,
            mut pos_rx,
            mut wait_rx,
        } => {
            let _ = state.events_tx.send(RunEvent::Waiting {
                position: initial_position,
            });
            let mut last_waiting_emit = tokio::time::Instant::now();
            let mut pending_pos: Option<u32> = None;
            let queue_sleep = tokio::time::sleep_until(submitted_at + QUEUE_TIMEOUT);
            let mut queue_sleep = pin!(queue_sleep);

            loop {
                let flush_fut = async {
                    if pending_pos.is_some() {
                        tokio::time::sleep_until(last_waiting_emit + WAITING_EVENT_THROTTLE).await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                };

                tokio::select! {
                    res = &mut wait_rx => {
                        match res {
                            Ok(WaitOutcome::Started(guard)) => break Some(guard),
                            Ok(WaitOutcome::Cancelled(reason)) => {
                                let end = match reason {
                                    CancelReason::Timeout => failed_end(
                                        0,
                                        0,
                                        0,
                                        None,
                                        param_info,
                                        "queue_timeout",
                                        "query timed out while waiting in queue",
                                        None,
                                    ),
                                    CancelReason::User | CancelReason::Shutdown => {
                                        cancelled_end(0, 0, 0, None, param_info)
                                    }
                                };
                                finish_run(&inner, run_id, &state, end);
                                return;
                            }
                            Err(_) => {
                                finish_run(&inner, run_id, &state, cancelled_end(0, 0, 0, None, param_info));
                                return;
                            }
                        }
                    }
                    changed = pos_rx.changed() => {
                        if changed.is_ok() {
                            let pos = *pos_rx.borrow_and_update();
                            if last_waiting_emit.elapsed() >= WAITING_EVENT_THROTTLE {
                                let _ = state.events_tx.send(RunEvent::Waiting { position: pos });
                                last_waiting_emit = tokio::time::Instant::now();
                                pending_pos = None;
                            } else {
                                pending_pos = Some(pos);
                            }
                        }
                    }
                    () = flush_fut => {
                        if let Some(pos) = pending_pos.take() {
                            let _ = state.events_tx.send(RunEvent::Waiting { position: pos });
                            last_waiting_emit = tokio::time::Instant::now();
                        }
                    }
                    () = &mut queue_sleep => {
                        if inner.scheduler.expire_waiting(run_id) {
                            let end = failed_end(
                                0,
                                0,
                                0,
                                None,
                                param_info,
                                "queue_timeout",
                                "query timed out while waiting in queue",
                                None,
                            );
                            finish_run(&inner, run_id, &state, end);
                            return;
                        }
                        // Promoted right as timer fired; next loop iteration reads Started from wait_rx.
                    }
                }
            }
        }
    };

    // Entered Running state: timeout is measured strictly from here.
    let _ = state.events_tx.send(RunEvent::Running);
    let run_started_at = tokio::time::Instant::now();
    let timeout_dur = Duration::from_secs(u64::from(spec.timeout_secs));
    let progress = SinkProgress::default();

    let sink = match FileResultSink::create(
        &inner.store,
        project_id,
        run_id,
        u64::from(spec.max_rows),
        spec.max_bytes,
        progress.clone(),
    ) {
        Ok(sink) => sink,
        Err(err) => {
            drop(started_guard.take());
            let end = failed_end(
                0,
                0,
                run_started_at.elapsed().as_millis() as u64,
                None,
                param_info,
                err.code(),
                err.to_string(),
                None,
            );
            finish_run(&inner, run_id, &state, end);
            return;
        }
    };

    let ctx_cancel = inner.scheduler.running_token(run_id).unwrap_or_default();

    let RunSource {
        connector,
        source_id,
        config,
        secrets,
        project_dir,
        query,
    } = spec.source;
    let query_req = QueryRequest::checked(query.query, query.params, timeout_dur);

    let mut connector_join = tokio::spawn(async move {
        let mut sink = sink;
        let ctx = ConnectorContext {
            project_id,
            source_id,
            config: &config,
            secrets: &secrets,
            project_dir: project_dir.as_ref(),
            cancel: ctx_cancel.clone(),
        };
        connector.query(&ctx, &query_req, &mut sink).await?;
        Ok::<FileResultSink, ConnectorError>(sink)
    });

    let run_deadline = run_started_at + timeout_dur;
    let cancel_token = inner.scheduler.running_token(run_id).unwrap_or_default();
    let mut ready_rx = progress.subscribe();

    let mut last_emitted_ready = 0u64;
    let mut last_rows_emit: Option<tokio::time::Instant> = None;
    let mut pending_rows = false;
    let mut confirm_deadline: Option<tokio::time::Instant> = None;
    let mut timed_out = false;

    enum ExecOutcome {
        Finished(Result<Result<FileResultSink, ConnectorError>, tokio::task::JoinError>),
        ConfirmTimedOut,
    }

    let exec_outcome = loop {
        let rows_flush_fut = async {
            if let Some(last) = last_rows_emit
                && pending_rows
            {
                tokio::time::sleep_until(last + ROWS_EVENT_THROTTLE).await;
            } else {
                std::future::pending::<()>().await;
            }
        };

        if let Some(deadline) = confirm_deadline {
            tokio::select! {
                res = &mut connector_join => break ExecOutcome::Finished(res),
                () = tokio::time::sleep_until(deadline) => break ExecOutcome::ConfirmTimedOut,
            }
        } else {
            tokio::select! {
                res = &mut connector_join => break ExecOutcome::Finished(res),
                () = cancel_token.cancelled() => {
                    confirm_deadline = Some(tokio::time::Instant::now() + CANCEL_CONFIRM_GRACE);
                }
                () = tokio::time::sleep_until(run_deadline) => {
                    timed_out = true;
                    inner.scheduler.cancel_internal(run_id, CancelReason::Timeout);
                    confirm_deadline = Some(tokio::time::Instant::now() + CANCEL_CONFIRM_GRACE);
                }
                changed = ready_rx.changed() => {
                    if changed.is_ok() {
                        let ready = *ready_rx.borrow_and_update();
                        if ready > last_emitted_ready {
                            if last_rows_emit.is_none_or(|t| t.elapsed() >= ROWS_EVENT_THROTTLE) {
                                let _ = state.events_tx.send(RunEvent::Rows { ready });
                                last_emitted_ready = ready;
                                last_rows_emit = Some(tokio::time::Instant::now());
                                pending_rows = false;
                            } else {
                                pending_rows = true;
                            }
                        }
                    }
                }
                () = rows_flush_fut => {
                    let (ready, _, _, _) = progress.snapshot();
                    if ready > last_emitted_ready {
                        let _ = state.events_tx.send(RunEvent::Rows { ready });
                        last_emitted_ready = ready;
                        last_rows_emit = Some(tokio::time::Instant::now());
                    }
                    pending_rows = false;
                }
            }
        }
    };

    let elapsed_ms = run_started_at.elapsed().as_millis() as u64;
    let end = match exec_outcome {
        ExecOutcome::Finished(Ok(Ok(sink))) => {
            let (rows, bytes, cut, _) = progress.snapshot();
            match sink.finish() {
                Ok(()) => {
                    drop(started_guard.take());
                    if rows > last_emitted_ready {
                        let _ = state.events_tx.send(RunEvent::Rows { ready: rows });
                    }
                    RunEnd {
                        state: EndState::Succeeded,
                        rows,
                        bytes,
                        elapsed_ms,
                        cut,
                        parameters: param_info,
                        error: None,
                    }
                }
                Err(store_err) => {
                    drop(started_guard.take());
                    failed_end(
                        rows,
                        bytes,
                        elapsed_ms,
                        cut,
                        param_info,
                        store_err.code(),
                        store_err.to_string(),
                        None,
                    )
                }
            }
        }
        ExecOutcome::Finished(Ok(Err(conn_err))) => {
            inner.store.abort_writing(project_id, run_id);
            drop(started_guard.take());
            let (rows, bytes, cut, storage_err) = progress.snapshot();
            if let Some(err) = storage_err {
                failed_end(
                    rows,
                    bytes,
                    elapsed_ms,
                    cut,
                    param_info,
                    err.code(),
                    err.to_string(),
                    None,
                )
            } else if conn_err.code == ConnectorErrorCode::Cancelled {
                if timed_out || inner.scheduler.cancel_reason(run_id) == Some(CancelReason::Timeout)
                {
                    failed_end(
                        rows,
                        bytes,
                        elapsed_ms,
                        cut,
                        param_info,
                        "query_timeout",
                        "query timed out",
                        None,
                    )
                } else {
                    cancelled_end(rows, bytes, elapsed_ms, cut, param_info)
                }
            } else if conn_err.is_cancel_unconfirmed() {
                failed_end(
                    rows,
                    bytes,
                    elapsed_ms,
                    cut,
                    param_info,
                    "cancel_unconfirmed",
                    conn_err.message,
                    None,
                )
            } else {
                let code = match conn_err.code {
                    ConnectorErrorCode::Internal => "internal_error",
                    other => other.as_str(),
                };
                failed_end(
                    rows,
                    bytes,
                    elapsed_ms,
                    cut,
                    param_info,
                    code,
                    conn_err.message,
                    conn_err.position,
                )
            }
        }
        ExecOutcome::Finished(Err(join_err)) => {
            inner.store.abort_writing(project_id, run_id);
            drop(started_guard.take());
            let (rows, bytes, cut, _) = progress.snapshot();
            if join_err.is_panic() {
                tracing::warn!(%run_id, %project_id, "query task panicked");
            }
            failed_end(
                rows,
                bytes,
                elapsed_ms,
                cut,
                param_info,
                "internal_error",
                "query execution failed unexpectedly",
                None,
            )
        }
        ExecOutcome::ConfirmTimedOut => {
            connector_join.abort();
            inner.store.abort_writing(project_id, run_id);
            drop(started_guard.take());
            let (rows, bytes, cut, _) = progress.snapshot();
            tracing::warn!(%run_id, %project_id, "query connector did not confirm cancellation within grace period");
            failed_end(
                rows,
                bytes,
                elapsed_ms,
                cut,
                param_info,
                "cancel_unconfirmed",
                "could not confirm that the query stopped on the data source",
                None,
            )
        }
    };

    finish_run(&inner, run_id, &state, end);
}

fn finish_run(inner: &Arc<EngineInner>, run_id: Uuid, state: &Arc<RunState>, end: RunEnd) {
    let _ = state.ended_tx.send(Some(end));
    inner.record_finished(run_id);
}

#[allow(clippy::too_many_arguments)]
fn failed_end(
    rows: u64,
    bytes: u64,
    elapsed_ms: u64,
    cut: Option<CutReason>,
    parameters: Vec<ParameterInfo>,
    code: &str,
    message: impl Into<String>,
    position: Option<data2dash_protocol::sources::ErrorPosition>,
) -> RunEnd {
    RunEnd {
        state: EndState::Failed,
        rows,
        bytes,
        elapsed_ms,
        cut,
        parameters,
        error: Some(RunError {
            code: code.to_owned(),
            message: message.into(),
            position,
        }),
    }
}

fn cancelled_end(
    rows: u64,
    bytes: u64,
    elapsed_ms: u64,
    cut: Option<CutReason>,
    parameters: Vec<ParameterInfo>,
) -> RunEnd {
    RunEnd {
        state: EndState::Cancelled,
        rows,
        bytes,
        elapsed_ms,
        cut,
        parameters,
        error: None,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::atomic::AtomicBool;

    use data2dash_protocol::{
        queries::{DEFAULT_QUERY_MAX_BYTES, DEFAULT_QUERY_MAX_ROWS, QueryColumn, RunParams},
        sources::{
            CanonicalType, CatalogHierarchy, ConnectorCategory, ConnectorDescriptor,
            DiscoverSummary, SourceWarning, SqlDialect, TestSourceAnswer,
        },
    };
    use data2dash_sqlguard::Dialect;
    use futures_util::future::BoxFuture;
    use tokio::sync::Notify;

    use crate::connectors::{
        Connector, ConnectorContext, ConnectorError, DiscoverSink, PreviewPage, PreviewRequest,
        QueryRequest, result::ResultSink,
    };

    use self::params::bind_query;
    use self::store::tests::TestDir;
    use super::*;

    #[derive(Clone, Copy)]
    enum FakeMode {
        WaitGate,
        IgnoreCancel,
        Panic,
        WaitHung,
        ImmediateFinish,
    }

    struct FakeGate {
        entered: Notify,
        release: Notify,
        opened: AtomicBool,
        is_entered: AtomicBool,
        started_count: AtomicUsize,
        max_concurrent: AtomicUsize,
    }

    impl FakeGate {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                entered: Notify::new(),
                release: Notify::new(),
                opened: AtomicBool::new(false),
                is_entered: AtomicBool::new(false),
                started_count: AtomicUsize::new(0),
                max_concurrent: AtomicUsize::new(0),
            })
        }

        fn open(&self) {
            self.opened.store(true, Ordering::Release);
            self.release.notify_waiters();
        }

        async fn wait_open(&self) {
            while !self.opened.load(Ordering::Acquire) {
                self.release.notified().await;
            }
        }

        fn record_enter(&self) {
            let now = self.started_count.fetch_add(1, Ordering::AcqRel) + 1;
            self.max_concurrent.fetch_max(now, Ordering::AcqRel);
            self.is_entered.store(true, Ordering::Release);
            self.entered.notify_waiters();
        }

        fn record_exit(&self) {
            self.started_count.fetch_sub(1, Ordering::AcqRel);
        }

        async fn wait_entered(&self) {
            while !self.is_entered.load(Ordering::Acquire) {
                self.entered.notified().await;
            }
        }
    }

    struct FakeConnector {
        uses_worker: bool,
        mode: FakeMode,
        gate: Arc<FakeGate>,
        descriptor: ConnectorDescriptor,
    }

    impl FakeConnector {
        fn new(uses_worker: bool, mode: FakeMode, gate: Arc<FakeGate>) -> Arc<Self> {
            Arc::new(Self {
                uses_worker,
                mode,
                gate,
                descriptor: ConnectorDescriptor {
                    kind: if uses_worker {
                        "fake_worker".to_owned()
                    } else {
                        "fake_db".to_owned()
                    },
                    display_name_key: "fake".to_owned(),
                    description_key: "fake".to_owned(),
                    category: ConnectorCategory::Database,
                    dialect: Some(SqlDialect::PostgreSql),
                    hierarchy: CatalogHierarchy::TableOnly,
                    supports_preview: false,
                    supports_query: true,
                    fields: Vec::new(),
                    presets: Vec::new(),
                    connection_url: None,
                    file_input: None,
                    read_only_sql: None,
                    oauth: None,
                },
            })
        }
    }

    impl Connector for FakeConnector {
        fn descriptor(&self) -> ConnectorDescriptor {
            self.descriptor.clone()
        }

        fn validate_config(&self, _config: &Value) -> Result<(), ConnectorError> {
            Ok(())
        }

        fn static_warnings(&self, _config: &Value) -> Vec<SourceWarning> {
            Vec::new()
        }

        fn test_connection<'a>(
            &'a self,
            _ctx: &'a ConnectorContext<'a>,
        ) -> BoxFuture<'a, Result<TestSourceAnswer, ConnectorError>> {
            Box::pin(async {
                Ok(TestSourceAnswer {
                    ok: true,
                    server_version: None,
                    latency_ms: None,
                    warnings: Vec::new(),
                    error: None,
                })
            })
        }

        fn discover<'a>(
            &'a self,
            _ctx: &'a ConnectorContext<'a>,
            _sink: &'a mut dyn DiscoverSink,
        ) -> BoxFuture<'a, Result<DiscoverSummary, ConnectorError>> {
            Box::pin(async {
                Ok(DiscoverSummary {
                    schema_count: 0,
                    table_count: 0,
                    column_count: 0,
                    warnings: Vec::new(),
                })
            })
        }

        fn preview_page<'a>(
            &'a self,
            _ctx: &'a ConnectorContext<'a>,
            _req: &'a PreviewRequest,
        ) -> BoxFuture<'a, Result<PreviewPage, ConnectorError>> {
            Box::pin(async {
                Err(ConnectorError::new(
                    ConnectorErrorCode::Unsupported,
                    "unused",
                ))
            })
        }

        fn uses_worker(&self) -> bool {
            self.uses_worker
        }

        fn query<'a>(
            &'a self,
            ctx: &'a ConnectorContext<'a>,
            _req: &'a QueryRequest,
            sink: &'a mut dyn ResultSink,
        ) -> BoxFuture<'a, Result<(), ConnectorError>> {
            Box::pin(async move {
                self.gate.record_enter();
                let cols = vec![QueryColumn {
                    name: "v".to_owned(),
                    data_type: "int".to_owned(),
                    canonical_type: CanonicalType::Int64,
                    precision: None,
                    scale: None,
                }];
                sink.columns(cols).await?;

                match self.mode {
                    FakeMode::ImmediateFinish => {
                        let _ = sink.row_json(b"[1]\n").await?;
                        self.gate.record_exit();
                        Ok(())
                    }
                    FakeMode::Panic => {
                        self.gate.record_exit();
                        panic!("simulated connector panic");
                    }
                    FakeMode::IgnoreCancel => {
                        let _ = sink.row_json(b"[1]\n").await?;
                        std::future::pending::<()>().await;
                        unreachable!()
                    }
                    FakeMode::WaitHung => {
                        // Hung awaiting sink/driver work, honoring ctx.cancel when timeout fires.
                        ctx.cancel.cancelled().await;
                        self.gate.record_exit();
                        Err(ConnectorError::new(
                            ConnectorErrorCode::Cancelled,
                            "cancelled",
                        ))
                    }
                    FakeMode::WaitGate => {
                        tokio::select! {
                            () = self.gate.wait_open() => {
                                let _ = sink.row_json(b"[42]\n").await?;
                                self.gate.record_exit();
                                Ok(())
                            }
                            () = ctx.cancel.cancelled() => {
                                self.gate.record_exit();
                                Err(ConnectorError::new(
                                    ConnectorErrorCode::Cancelled,
                                    "cancelled",
                                ))
                            }
                        }
                    }
                }
            })
        }
    }

    fn make_spec(
        run_id: Uuid,
        project_id: Uuid,
        owner: RunOwner,
        timeout_secs: u32,
        connector: Arc<dyn Connector>,
    ) -> RunSpec {
        let query = bind_query(
            "SELECT 1",
            Dialect::PostgreSql,
            &RunParams {
                values: BTreeMap::new(),
                date_range: None,
            },
        )
        .unwrap();
        RunSpec {
            run_id,
            project_id,
            owner,
            timeout_secs,
            max_rows: DEFAULT_QUERY_MAX_ROWS,
            max_bytes: DEFAULT_QUERY_MAX_BYTES,
            source: RunSource {
                connector,
                source_id: None,
                config: Value::Null,
                secrets: SecretMap::default(),
                project_dir: None,
                query,
            },
        }
    }

    fn new_engine(dir: &TestDir) -> Engine {
        let store = ResultStore::open(dir.path().join("results")).unwrap();
        Engine::new(store)
    }

    #[tokio::test(start_paused = true)]
    async fn enforces_4_per_project_8_per_runner_4_per_user_and_3_worker_and_system_exempt() {
        let dir = TestDir::new();
        let engine = new_engine(&dir);

        // 1. 4 per project, busy project A never blocks project B.
        let proj_a = Uuid::now_v7();
        let proj_b = Uuid::now_v7();
        let gate_a = FakeGate::new();
        let conn_a = FakeConnector::new(false, FakeMode::WaitGate, gate_a.clone());
        let gate_b = FakeGate::new();
        let conn_b = FakeConnector::new(false, FakeMode::ImmediateFinish, gate_b);

        let mut handles_a = Vec::new();
        for i in 0..5 {
            let mut h = engine
                .submit(make_spec(
                    Uuid::now_v7(),
                    proj_a,
                    RunOwner::User { id: Uuid::now_v7() },
                    30,
                    conn_a.clone(),
                ))
                .unwrap();
            if i < 4 {
                assert!(matches!(h.next_event().await, Some(RunEvent::Running)));
            } else {
                assert!(matches!(
                    h.next_event().await,
                    Some(RunEvent::Waiting { position: 1 })
                ));
            }
            handles_a.push(h);
        }
        assert_eq!(engine.scheduler().snapshot_counts(), (4, 0, 1));

        // Project B starts and finishes immediately even while Project A is full and queued!
        let mut h_b = engine
            .submit(make_spec(
                Uuid::now_v7(),
                proj_b,
                RunOwner::User { id: Uuid::now_v7() },
                30,
                conn_b,
            ))
            .unwrap();
        assert!(matches!(h_b.next_event().await, Some(RunEvent::Running)));
        let end_b = h_b.wait_end().await;
        assert_eq!(end_b.state, EndState::Succeeded);
        assert_eq!(end_b.rows, 1);

        gate_a.open();
        for mut h in handles_a {
            assert_eq!(h.wait_end().await.state, EndState::Succeeded);
        }

        // 2. 8 per runner across distinct projects/users; 9th waits.
        let gate_runner = FakeGate::new();
        let conn_runner = FakeConnector::new(false, FakeMode::WaitGate, gate_runner.clone());
        let mut handles_r = Vec::new();
        for i in 0..9 {
            let mut h = engine
                .submit(make_spec(
                    Uuid::now_v7(),
                    Uuid::now_v7(),
                    RunOwner::User { id: Uuid::now_v7() },
                    30,
                    conn_runner.clone(),
                ))
                .unwrap();
            if i < 8 {
                assert!(matches!(h.next_event().await, Some(RunEvent::Running)));
            } else {
                assert!(matches!(
                    h.next_event().await,
                    Some(RunEvent::Waiting { position: 1 })
                ));
            }
            handles_r.push(h);
        }
        assert_eq!(engine.scheduler().snapshot_counts(), (8, 0, 1));
        gate_runner.open();
        for mut h in handles_r {
            assert_eq!(h.wait_end().await.state, EndState::Succeeded);
        }

        // 3. 4 per user (even across different projects), System exempt from user limit.
        let user_x = Uuid::now_v7();
        let gate_u = FakeGate::new();
        let conn_u = FakeConnector::new(false, FakeMode::WaitGate, gate_u.clone());
        let mut handles_u = Vec::new();
        for i in 0..5 {
            let mut h = engine
                .submit(make_spec(
                    Uuid::now_v7(),
                    Uuid::now_v7(),
                    RunOwner::User { id: user_x },
                    30,
                    conn_u.clone(),
                ))
                .unwrap();
            if i < 4 {
                assert!(matches!(h.next_event().await, Some(RunEvent::Running)));
            } else {
                assert!(matches!(
                    h.next_event().await,
                    Some(RunEvent::Waiting { position: 1 })
                ));
            }
            handles_u.push(h);
        }
        // System owner starts 5th+ running query across other projects with no user limit!
        let mut sys_h = engine
            .submit(make_spec(
                Uuid::now_v7(),
                Uuid::now_v7(),
                RunOwner::System,
                30,
                FakeConnector::new(false, FakeMode::ImmediateFinish, FakeGate::new()),
            ))
            .unwrap();
        assert!(matches!(sys_h.next_event().await, Some(RunEvent::Running)));
        assert_eq!(sys_h.wait_end().await.state, EndState::Succeeded);
        gate_u.open();
        for mut h in handles_u {
            assert_eq!(h.wait_end().await.state, EndState::Succeeded);
        }

        // 4. 3 that use the worker (4th worker query waits even when runner slots < 8).
        let gate_w = FakeGate::new();
        let conn_w = FakeConnector::new(true, FakeMode::WaitGate, gate_w.clone());
        let mut handles_w = Vec::new();
        for i in 0..4 {
            let mut h = engine
                .submit(make_spec(
                    Uuid::now_v7(),
                    Uuid::now_v7(),
                    RunOwner::User { id: Uuid::now_v7() },
                    30,
                    conn_w.clone(),
                ))
                .unwrap();
            if i < 3 {
                assert!(matches!(h.next_event().await, Some(RunEvent::Running)));
            } else {
                assert!(matches!(
                    h.next_event().await,
                    Some(RunEvent::Waiting { position: 1 })
                ));
            }
            handles_w.push(h);
        }
        assert_eq!(engine.scheduler().snapshot_counts(), (3, 3, 1));
        gate_w.open();
        for mut h in handles_w {
            assert_eq!(h.wait_end().await.state, EndState::Succeeded);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn cancel_in_line_cancel_twice_cancel_against_end_and_drop_handle() {
        let dir = TestDir::new();
        let engine = new_engine(&dir);
        let proj = Uuid::now_v7();

        // Occupy 4 slots on project `proj`.
        let gate = FakeGate::new();
        let blocker = FakeConnector::new(false, FakeMode::WaitGate, gate.clone());
        let mut blockers = Vec::new();
        for _ in 0..4 {
            let mut h = engine
                .submit(make_spec(
                    Uuid::now_v7(),
                    proj,
                    RunOwner::System,
                    30,
                    blocker.clone(),
                ))
                .unwrap();
            let _ = h.next_event().await;
            blockers.push(h);
        }

        // Submit 2 waiting runs; drop handle of w1 (must NOT cancel!), then cancel w1 in line twice.
        let w1_id = Uuid::now_v7();
        let mut w1 = engine
            .submit(make_spec(
                w1_id,
                proj,
                RunOwner::System,
                30,
                blocker.clone(),
            ))
            .unwrap();
        assert!(matches!(
            w1.next_event().await,
            Some(RunEvent::Waiting { position: 1 })
        ));
        let w2_id = Uuid::now_v7();
        let mut w2 = engine
            .submit(make_spec(
                w2_id,
                proj,
                RunOwner::System,
                30,
                blocker.clone(),
            ))
            .unwrap();
        assert!(matches!(
            w2.next_event().await,
            Some(RunEvent::Waiting { position: 2 })
        ));

        // Wrong project cannot cancel w1.
        assert!(!engine.cancel(Uuid::now_v7(), w1_id));
        // Real project cancels w1 while waiting; second cancel returns false.
        assert!(engine.cancel(proj, w1_id));
        assert!(!engine.cancel(proj, w1_id));
        assert_eq!(w1.wait_end().await.state, EndState::Cancelled);

        // Dropping w2's handle does NOT cancel it; release blockers -> w2 runs!
        drop(w2);
        gate.open();
        for mut b in blockers {
            assert_eq!(b.wait_end().await.state, EndState::Succeeded);
        }
        assert!(engine.cancel(proj, w2_id) || engine.open_page(proj, w2_id, 0, 10).is_ok());

        // Cancel against end: immediate finishing connector finishes Ok(()) cleanly; subsequent cancel returns false.
        let race_id = Uuid::now_v7();
        let mut race = engine
            .submit(make_spec(
                race_id,
                proj,
                RunOwner::System,
                30,
                FakeConnector::new(false, FakeMode::ImmediateFinish, FakeGate::new()),
            ))
            .unwrap();
        let end = race.wait_end().await;
        assert_eq!(end.state, EndState::Succeeded);
        assert!(!engine.cancel(proj, race_id));
    }

    #[tokio::test(start_paused = true)]
    async fn panic_frees_place_and_hungry_connector_ends_at_timeout() {
        let dir = TestDir::new();
        let engine = new_engine(&dir);
        let proj = Uuid::now_v7();

        let p_id = Uuid::now_v7();
        let mut p_handle = engine
            .submit(make_spec(
                p_id,
                proj,
                RunOwner::System,
                30,
                FakeConnector::new(false, FakeMode::Panic, FakeGate::new()),
            ))
            .unwrap();
        let p_end = p_handle.wait_end().await;
        assert_eq!(p_end.state, EndState::Failed);
        assert_eq!(p_end.error.unwrap().code, "internal_error");
        assert_eq!(engine.scheduler().snapshot_counts(), (0, 0, 0));
        assert!(!engine.store().result_path(proj, p_id).exists());

        // Hung connector (awaiting sink/work) ends cleanly at timeout_secs = 2s.
        let hung_id = Uuid::now_v7();
        let mut hung = engine
            .submit(make_spec(
                hung_id,
                proj,
                RunOwner::System,
                2,
                FakeConnector::new(false, FakeMode::WaitHung, FakeGate::new()),
            ))
            .unwrap();
        assert!(matches!(hung.next_event().await, Some(RunEvent::Running)));
        tokio::time::advance(Duration::from_secs(2)).await;
        let hung_end = hung.wait_end().await;
        assert_eq!(hung_end.state, EndState::Failed);
        assert_eq!(hung_end.error.unwrap().code, "query_timeout");
        assert_eq!(engine.scheduler().snapshot_counts(), (0, 0, 0));
    }

    #[tokio::test(start_paused = true)]
    async fn connector_ignoring_cancel_gives_cancel_unconfirmed_after_5s() {
        let dir = TestDir::new();
        let engine = new_engine(&dir);
        let proj = Uuid::now_v7();
        let run_id = Uuid::now_v7();
        let gate = FakeGate::new();

        let mut h = engine
            .submit(make_spec(
                run_id,
                proj,
                RunOwner::System,
                30,
                FakeConnector::new(false, FakeMode::IgnoreCancel, gate.clone()),
            ))
            .unwrap();
        assert!(matches!(h.next_event().await, Some(RunEvent::Running)));
        gate.wait_entered().await;

        assert!(engine.cancel(proj, run_id));
        // Still waiting during the 5s grace window.
        tokio::time::advance(Duration::from_secs(4)).await;
        assert!(h.try_end().is_none());

        // Past 5s -> cancel_unconfirmed and slot freed!
        tokio::time::advance(Duration::from_secs(1)).await;
        let end = h.wait_end().await;
        assert_eq!(end.state, EndState::Failed);
        assert_eq!(end.error.unwrap().code, "cancel_unconfirmed");
        assert_eq!(engine.scheduler().snapshot_counts(), (0, 0, 0));
    }

    #[tokio::test(start_paused = true)]
    async fn duplicate_run_id_starts_one_run_and_timeout_starts_at_running() {
        let dir = TestDir::new();
        let engine = new_engine(&dir);
        let proj = Uuid::now_v7();

        // Duplicate run_id starts only once.
        let gate = FakeGate::new();
        let run_id = Uuid::now_v7();
        let conn = FakeConnector::new(false, FakeMode::WaitGate, gate.clone());
        let mut h1 = engine
            .submit(make_spec(run_id, proj, RunOwner::System, 30, conn.clone()))
            .unwrap();
        let mut h2 = engine
            .submit(make_spec(run_id, proj, RunOwner::System, 30, conn.clone()))
            .unwrap();
        gate.wait_entered().await;
        assert_eq!(gate.max_concurrent.load(Ordering::Acquire), 1);

        // Wrong project with same run_id is rejected.
        let err = engine
            .submit(make_spec(
                run_id,
                Uuid::now_v7(),
                RunOwner::System,
                30,
                conn.clone(),
            ))
            .err()
            .unwrap();
        assert_eq!(err.code, "invalid_argument");

        gate.open();
        assert_eq!(h1.wait_end().await.state, EndState::Succeeded);
        assert_eq!(h2.wait_end().await.state, EndState::Succeeded);
    }

    #[tokio::test(start_paused = true)]
    async fn queue_timeout_fires_after_300s_while_run_timeout_counts_from_start() {
        let dir = TestDir::new();
        let engine = new_engine(&dir);
        let proj = Uuid::now_v7();
        let gate = FakeGate::new();
        let blocker = FakeConnector::new(false, FakeMode::WaitGate, gate.clone());

        let mut blockers = Vec::new();
        for _ in 0..4 {
            let mut h = engine
                .submit(make_spec(
                    Uuid::now_v7(),
                    proj,
                    RunOwner::System,
                    120,
                    blocker.clone(),
                ))
                .unwrap();
            let _ = h.next_event().await;
            blockers.push(h);
        }

        // Queue waiter with 2s run timeout. Wait 10s in line -> must NOT time out while waiting!
        let mut waited = engine
            .submit(make_spec(
                Uuid::now_v7(),
                proj,
                RunOwner::System,
                2,
                FakeConnector::new(false, FakeMode::WaitHung, FakeGate::new()),
            ))
            .unwrap();
        assert!(matches!(
            waited.next_event().await,
            Some(RunEvent::Waiting { position: 1 })
        ));
        tokio::time::advance(Duration::from_secs(10)).await;
        assert!(waited.try_end().is_none());

        // Release blockers -> waiter enters Running; timeout is 2s FROM NOW!
        gate.open();
        for mut b in blockers {
            assert_eq!(b.wait_end().await.state, EndState::Succeeded);
        }
        assert!(matches!(waited.next_event().await, Some(RunEvent::Running)));
        tokio::time::advance(Duration::from_secs(1)).await;
        assert!(waited.try_end().is_none());
        tokio::time::advance(Duration::from_secs(1)).await;
        let end = waited.wait_end().await;
        assert_eq!(end.state, EndState::Failed);
        assert_eq!(end.error.unwrap().code, "query_timeout");

        // Now test 300s queue_timeout directly with a second wave of blockers ahead in queue.
        let gate2 = FakeGate::new();
        let blocker2 = FakeConnector::new(false, FakeMode::WaitGate, gate2);
        let mut blockers2 = Vec::new();
        for _ in 0..4 {
            let mut h = engine
                .submit(make_spec(
                    Uuid::now_v7(),
                    proj,
                    RunOwner::System,
                    200,
                    blocker2.clone(),
                ))
                .unwrap();
            let _ = h.next_event().await;
            blockers2.push(h);
        }
        let mut wave2 = Vec::new();
        for pos in 1..=4 {
            let mut h = engine
                .submit(make_spec(
                    Uuid::now_v7(),
                    proj,
                    RunOwner::System,
                    200,
                    blocker2.clone(),
                ))
                .unwrap();
            assert!(matches!(
                h.next_event().await,
                Some(RunEvent::Waiting { position }) if position == pos
            ));
            wave2.push(h);
        }
        let mut too_long = engine
            .submit(make_spec(
                Uuid::now_v7(),
                proj,
                RunOwner::System,
                30,
                blocker2.clone(),
            ))
            .unwrap();
        assert!(matches!(
            too_long.next_event().await,
            Some(RunEvent::Waiting { position: 5 })
        ));
        // Step past t=200s so blockers2 end and wave2 promotes to Running (running until t=400s),
        // then step past t=300s so too_long hits queue_timeout while wave2 occupies all 4 slots.
        tokio::time::advance(Duration::from_secs(210)).await;
        tokio::time::advance(Duration::from_secs(90)).await;
        let q_end = too_long.wait_end().await;
        assert_eq!(q_end.state, EndState::Failed);
        assert_eq!(q_end.error.unwrap().code, "queue_timeout");

        engine.shutdown(Duration::from_secs(5)).await;
        for mut b in blockers2 {
            let _ = b.wait_end().await;
        }
        for mut b in wave2 {
            assert_eq!(b.wait_end().await.state, EndState::Cancelled);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn engine_rejects_max_rows_or_max_bytes_above_runner_upper_limit() {
        let dir = TestDir::new();
        let engine = new_engine(&dir);
        let proj = Uuid::now_v7();

        let mut too_many_rows = make_spec(
            Uuid::now_v7(),
            proj,
            RunOwner::System,
            30,
            FakeConnector::new(false, FakeMode::ImmediateFinish, FakeGate::new()),
        );
        too_many_rows.max_rows = MAX_RUN_ROWS + 1;
        let err_rows = match engine.submit(too_many_rows) {
            Ok(_) => panic!("expected max_rows above upper limit to fail"),
            Err(e) => e,
        };
        assert_eq!(err_rows.code, "invalid_argument");

        let mut too_many_bytes = make_spec(
            Uuid::now_v7(),
            proj,
            RunOwner::System,
            30,
            FakeConnector::new(false, FakeMode::ImmediateFinish, FakeGate::new()),
        );
        too_many_bytes.max_bytes = MAX_RUN_BYTES + 1;
        let err_bytes = match engine.submit(too_many_bytes) {
            Ok(_) => panic!("expected max_bytes above upper limit to fail"),
            Err(e) => e,
        };
        assert_eq!(err_bytes.code, "invalid_argument");
    }
}
