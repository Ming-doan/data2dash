//! Single-lock query queue scheduler and concurrency/limit state machine.

use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex},
};

use data2dash_protocol::queries::RunOwner;
use tokio::sync::{oneshot, watch};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

pub const MAX_RUNNING_PER_PROJECT: usize = 4;
pub const MAX_RUNNING_PER_RUNNER: usize = 8;
pub const MAX_RUNNING_PER_USER: usize = 4;
pub const MAX_RUNNING_WORKER: usize = 3;
pub const MAX_WAITING_PER_PROJECT: usize = 20;
pub const MAX_WAITING_PER_RUNNER: usize = 32;
pub const MAX_OPEN_PER_USER: usize = 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CancelReason {
    User,
    Timeout,
    Shutdown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EnqueueRejection {
    QueueFull(&'static str),
    ShuttingDown,
}

pub enum WaitOutcome {
    Started(RunningGuard),
    Cancelled(CancelReason),
}

pub enum SubmitOutcome {
    Started(RunningGuard),
    Waiting {
        initial_position: u32,
        pos_rx: watch::Receiver<u32>,
        wait_rx: oneshot::Receiver<WaitOutcome>,
    },
}

struct WaitingEntry {
    run_id: Uuid,
    project_id: Uuid,
    owner: RunOwner,
    uses_worker: bool,
    pos_tx: watch::Sender<u32>,
    start_tx: Option<oneshot::Sender<WaitOutcome>>,
}

struct RunningEntry {
    project_id: Uuid,
    cancel: CancellationToken,
    cancel_reason: Option<CancelReason>,
}

enum RunSlotState {
    Waiting,
    Running(RunningEntry),
}

struct SchedulerInner {
    shutting_down: bool,
    running_total: usize,
    running_worker: usize,
    running_per_project: HashMap<Uuid, usize>,
    running_per_user: HashMap<Uuid, usize>,
    waiting_per_project: HashMap<Uuid, usize>,
    open_per_user: HashMap<Uuid, usize>,
    wait_queue: VecDeque<WaitingEntry>,
    runs: HashMap<Uuid, RunSlotState>,
}

impl SchedulerInner {
    fn new() -> Self {
        Self {
            shutting_down: false,
            running_total: 0,
            running_worker: 0,
            running_per_project: HashMap::new(),
            running_per_user: HashMap::new(),
            waiting_per_project: HashMap::new(),
            open_per_user: HashMap::new(),
            wait_queue: VecDeque::new(),
            runs: HashMap::new(),
        }
    }

    fn can_start(&self, project_id: Uuid, owner: RunOwner, uses_worker: bool) -> bool {
        if self.running_total >= MAX_RUNNING_PER_RUNNER {
            return false;
        }
        if uses_worker && self.running_worker >= MAX_RUNNING_WORKER {
            return false;
        }
        if self
            .running_per_project
            .get(&project_id)
            .copied()
            .unwrap_or(0)
            >= MAX_RUNNING_PER_PROJECT
        {
            return false;
        }
        if let RunOwner::User { id } = owner
            && self.running_per_user.get(&id).copied().unwrap_or(0) >= MAX_RUNNING_PER_USER
        {
            return false;
        }
        true
    }

    fn user_open_full(&self, owner: RunOwner) -> bool {
        if let RunOwner::User { id } = owner {
            self.open_per_user.get(&id).copied().unwrap_or(0) >= MAX_OPEN_PER_USER
        } else {
            false
        }
    }

    fn increment_open_user(&mut self, owner: RunOwner) {
        if let RunOwner::User { id } = owner {
            *self.open_per_user.entry(id).or_default() += 1;
        }
    }

    fn decrement_open_user(&mut self, owner: RunOwner) {
        if let RunOwner::User { id } = owner
            && let Some(count) = self.open_per_user.get_mut(&id)
        {
            *count = count.saturating_sub(1);
            if *count == 0 {
                self.open_per_user.remove(&id);
            }
        }
    }

    fn mark_started(&mut self, run_id: Uuid, project_id: Uuid, owner: RunOwner, uses_worker: bool) {
        self.running_total += 1;
        if uses_worker {
            self.running_worker += 1;
        }
        *self.running_per_project.entry(project_id).or_default() += 1;
        if let RunOwner::User { id } = owner {
            *self.running_per_user.entry(id).or_default() += 1;
        }
        self.runs.insert(
            run_id,
            RunSlotState::Running(RunningEntry {
                project_id,
                cancel: CancellationToken::new(),
                cancel_reason: None,
            }),
        );
    }

    fn decrement_running(&mut self, project_id: Uuid, owner: RunOwner, uses_worker: bool) {
        self.running_total = self.running_total.saturating_sub(1);
        if uses_worker {
            self.running_worker = self.running_worker.saturating_sub(1);
        }
        if let Some(count) = self.running_per_project.get_mut(&project_id) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                self.running_per_project.remove(&project_id);
            }
        }
        if let RunOwner::User { id } = owner
            && let Some(count) = self.running_per_user.get_mut(&id)
        {
            *count = count.saturating_sub(1);
            if *count == 0 {
                self.running_per_user.remove(&id);
            }
        }
        self.decrement_open_user(owner);
    }

    fn decrement_waiting(&mut self, project_id: Uuid, owner: RunOwner) {
        if let Some(count) = self.waiting_per_project.get_mut(&project_id) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                self.waiting_per_project.remove(&project_id);
            }
        }
        self.decrement_open_user(owner);
    }

    fn refresh_positions(&self) {
        for (idx, entry) in self.wait_queue.iter().enumerate() {
            let pos = (idx + 1) as u32;
            entry.pos_tx.send_if_modified(|current| {
                if *current != pos {
                    *current = pos;
                    true
                } else {
                    false
                }
            });
        }
    }
}

/// Central scheduler deciding queuing, immediate admission, head-of-line skipping, and
/// cancellation under one lock.
#[derive(Clone)]
pub struct Scheduler {
    inner: Arc<Mutex<SchedulerInner>>,
}

impl Default for Scheduler {
    fn default() -> Self {
        Self::new()
    }
}

impl Scheduler {
    #[must_use]
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(SchedulerInner::new())),
        }
    }

    /// Admits a new run immediately or places it into the wait queue.
    pub fn submit(
        &self,
        run_id: Uuid,
        project_id: Uuid,
        owner: RunOwner,
        uses_worker: bool,
    ) -> Result<SubmitOutcome, EnqueueRejection> {
        let mut inner = self.inner.lock().expect("scheduler mutex poisoned");
        if inner.shutting_down {
            return Err(EnqueueRejection::ShuttingDown);
        }
        if inner.user_open_full(owner) {
            return Err(EnqueueRejection::QueueFull(
                "user has reached the maximum number of open queries",
            ));
        }

        if inner.can_start(project_id, owner, uses_worker) {
            inner.increment_open_user(owner);
            inner.mark_started(run_id, project_id, owner, uses_worker);
            return Ok(SubmitOutcome::Started(RunningGuard {
                scheduler: self.clone(),
                run_id,
                project_id,
                owner,
                uses_worker,
                released: false,
            }));
        }

        if inner
            .waiting_per_project
            .get(&project_id)
            .copied()
            .unwrap_or(0)
            >= MAX_WAITING_PER_PROJECT
        {
            return Err(EnqueueRejection::QueueFull(
                "project query wait queue is full",
            ));
        }
        if inner.wait_queue.len() >= MAX_WAITING_PER_RUNNER {
            return Err(EnqueueRejection::QueueFull(
                "runner query wait queue is full",
            ));
        }

        inner.increment_open_user(owner);
        *inner.waiting_per_project.entry(project_id).or_default() += 1;
        let initial_position = (inner.wait_queue.len() + 1) as u32;
        let (pos_tx, pos_rx) = watch::channel(initial_position);
        let (start_tx, wait_rx) = oneshot::channel();
        inner.wait_queue.push_back(WaitingEntry {
            run_id,
            project_id,
            owner,
            uses_worker,
            pos_tx,
            start_tx: Some(start_tx),
        });
        inner.runs.insert(run_id, RunSlotState::Waiting);

        Ok(SubmitOutcome::Waiting {
            initial_position,
            pos_rx,
            wait_rx,
        })
    }

    /// Returns the cancellation token for a currently running query, or `None` if already ended.
    #[must_use]
    pub fn running_token(&self, run_id: Uuid) -> Option<CancellationToken> {
        let inner = self.inner.lock().expect("scheduler mutex poisoned");
        match inner.runs.get(&run_id) {
            Some(RunSlotState::Running(entry)) => Some(entry.cancel.clone()),
            _ => None,
        }
    }

    /// Requests cancellation of a waiting or running query.
    ///
    /// Returns `true` if `run_id` belongs to `project_id` and is currently waiting or running.
    pub fn cancel(&self, project_id: Uuid, run_id: Uuid, reason: CancelReason) -> bool {
        let mut inner = self.inner.lock().expect("scheduler mutex poisoned");
        let Some(state) = inner.runs.get_mut(&run_id) else {
            return false;
        };

        match state {
            RunSlotState::Running(entry) => {
                if entry.project_id != project_id {
                    return false;
                }
                if entry.cancel_reason.is_none() {
                    entry.cancel_reason = Some(reason);
                }
                entry.cancel.cancel();
                true
            }
            RunSlotState::Waiting => {
                let Some(idx) = inner.wait_queue.iter().position(|w| w.run_id == run_id) else {
                    return false;
                };
                if inner.wait_queue[idx].project_id != project_id {
                    return false;
                }
                let mut removed = inner.wait_queue.remove(idx).expect("checked index");
                inner.runs.remove(&run_id);
                inner.decrement_waiting(removed.project_id, removed.owner);
                inner.refresh_positions();
                drop(inner);

                if let Some(tx) = removed.start_tx.take() {
                    let _ = tx.send(WaitOutcome::Cancelled(reason));
                }
                true
            }
        }
    }

    /// Expires a run only if it is still waiting in queue (never cancels a run that just
    /// entered `Running`).
    pub fn expire_waiting(&self, run_id: Uuid) -> bool {
        let mut inner = self.inner.lock().expect("scheduler mutex poisoned");
        let Some(RunSlotState::Waiting) = inner.runs.get(&run_id) else {
            return false;
        };
        let Some(idx) = inner.wait_queue.iter().position(|w| w.run_id == run_id) else {
            return false;
        };
        let mut removed = inner.wait_queue.remove(idx).expect("checked index");
        inner.runs.remove(&run_id);
        inner.decrement_waiting(removed.project_id, removed.owner);
        inner.refresh_positions();
        drop(inner);

        if let Some(tx) = removed.start_tx.take() {
            let _ = tx.send(WaitOutcome::Cancelled(CancelReason::Timeout));
        }
        true
    }

    /// Records a run-timeout or queue-timeout trigger internally (without checking `project_id`).
    pub fn cancel_internal(&self, run_id: Uuid, reason: CancelReason) -> bool {
        let mut inner = self.inner.lock().expect("scheduler mutex poisoned");
        match inner.runs.get_mut(&run_id) {
            Some(RunSlotState::Running(entry)) => {
                if entry.cancel_reason.is_none() {
                    entry.cancel_reason = Some(reason);
                }
                entry.cancel.cancel();
                true
            }
            Some(RunSlotState::Waiting) => {
                let Some(idx) = inner.wait_queue.iter().position(|w| w.run_id == run_id) else {
                    return false;
                };
                let mut removed = inner.wait_queue.remove(idx).expect("checked index");
                inner.runs.remove(&run_id);
                inner.decrement_waiting(removed.project_id, removed.owner);
                inner.refresh_positions();
                drop(inner);

                if let Some(tx) = removed.start_tx.take() {
                    let _ = tx.send(WaitOutcome::Cancelled(reason));
                }
                true
            }
            None => false,
        }
    }

    #[must_use]
    pub fn cancel_reason(&self, run_id: Uuid) -> Option<CancelReason> {
        let inner = self.inner.lock().expect("scheduler mutex poisoned");
        match inner.runs.get(&run_id) {
            Some(RunSlotState::Running(entry)) => entry.cancel_reason,
            _ => None,
        }
    }

    /// Marks the runner as shutting down: rejects future submits, cancels all waiting entries,
    /// and triggers cancellation on all running queries. Returns how many queries are currently
    /// running.
    pub fn shutdown_all(&self) -> usize {
        let mut inner = self.inner.lock().expect("scheduler mutex poisoned");
        inner.shutting_down = true;

        let waiting: Vec<WaitingEntry> = inner.wait_queue.drain(..).collect();
        for entry in &waiting {
            inner.runs.remove(&entry.run_id);
            inner.decrement_waiting(entry.project_id, entry.owner);
        }

        let mut running_count = 0usize;
        for state in inner.runs.values_mut() {
            if let RunSlotState::Running(entry) = state {
                running_count += 1;
                if entry.cancel_reason.is_none() {
                    entry.cancel_reason = Some(CancelReason::Shutdown);
                }
                entry.cancel.cancel();
            }
        }
        drop(inner);

        for mut entry in waiting {
            if let Some(tx) = entry.start_tx.take() {
                let _ = tx.send(WaitOutcome::Cancelled(CancelReason::Shutdown));
            }
        }

        running_count
    }

    #[cfg(test)]
    pub(crate) fn snapshot_counts(&self) -> (usize, usize, usize) {
        let inner = self.inner.lock().expect("scheduler mutex poisoned");
        (
            inner.running_total,
            inner.running_worker,
            inner.wait_queue.len(),
        )
    }

    fn release_and_pump(&self, run_id: Uuid, project_id: Uuid, owner: RunOwner, uses_worker: bool) {
        let mut promoted: Vec<(WaitingEntry, RunningGuard)> = Vec::new();
        {
            let mut inner = self.inner.lock().expect("scheduler mutex poisoned");
            if inner.runs.remove(&run_id).is_some() {
                inner.decrement_running(project_id, owner, uses_worker);
            }

            if !inner.shutting_down {
                let mut idx = 0;
                while idx < inner.wait_queue.len() && inner.running_total < MAX_RUNNING_PER_RUNNER {
                    let candidate = &inner.wait_queue[idx];
                    if inner.can_start(candidate.project_id, candidate.owner, candidate.uses_worker)
                    {
                        let entry = inner.wait_queue.remove(idx).expect("checked index");
                        // Adjust waiting_per_project (open_per_user stays transferred to Running).
                        if let Some(count) = inner.waiting_per_project.get_mut(&entry.project_id) {
                            *count = count.saturating_sub(1);
                            if *count == 0 {
                                inner.waiting_per_project.remove(&entry.project_id);
                            }
                        }
                        inner.mark_started(
                            entry.run_id,
                            entry.project_id,
                            entry.owner,
                            entry.uses_worker,
                        );
                        let guard = RunningGuard {
                            scheduler: self.clone(),
                            run_id: entry.run_id,
                            project_id: entry.project_id,
                            owner: entry.owner,
                            uses_worker: entry.uses_worker,
                            released: false,
                        };
                        promoted.push((entry, guard));
                    } else {
                        idx += 1;
                    }
                }
                inner.refresh_positions();
            }
        }

        for (mut entry, guard) in promoted {
            if let Some(tx) = entry.start_tx.take()
                && tx.send(WaitOutcome::Started(guard)).is_err()
            {
                // Receiver already dropped; RunningGuard drops here and triggers next pump.
            }
        }
    }
}

/// RAII running-slot guard: releases the slot even if the supervisor task is aborted or panics.
pub struct RunningGuard {
    scheduler: Scheduler,
    run_id: Uuid,
    project_id: Uuid,
    owner: RunOwner,
    uses_worker: bool,
    released: bool,
}

impl RunningGuard {
    pub fn release(mut self) {
        if !self.released {
            self.released = true;
            self.scheduler.release_and_pump(
                self.run_id,
                self.project_id,
                self.owner,
                self.uses_worker,
            );
        }
    }
}

impl Drop for RunningGuard {
    fn drop(&mut self) {
        if !self.released {
            self.released = true;
            self.scheduler.release_and_pump(
                self.run_id,
                self.project_id,
                self.owner,
                self.uses_worker,
            );
        }
    }
}
