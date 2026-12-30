use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

use data2dash_protocol::{
    CallError, Failure, Item,
    agents::{RunTurn, TurnContext, TurnEvent},
    queries::{MAX_PAGE_ROWS, MAX_QUERY_SQL_BYTES, ReadRows},
};
use serde_json::Value;
use time::{OffsetDateTime, macros::format_description};
use tokio::time::sleep_until;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{
    queries::{self, ChatTurnRow, EventUpdate, NewChatResult, StatusTransition, StepStarted},
    state::TurnRegistration,
    types::{
        AskPromptDto, ChatTurnLiveEvent, ChatTurnStatus, ChatTurnStreamEvent,
        MAX_CHAT_RESULT_BYTES, MAX_CHAT_RESULT_ROWS, MAX_DASHBOARD_TITLE_CHARS,
    },
};
use crate::{
    features::{
        projects::{ProjectPermission, require_project_access},
        queries::{PageStream, QueryColumnDto},
        sources::{project_runner, runner_owned_and_paired},
    },
    state::AppState,
};

const TURN_CALL_TIMEOUT: Duration = Duration::from_secs(660);
const READ_ROWS_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_RESULT_PULL_DURATION: Duration = Duration::from_secs(30);
const MAX_RESULT_PAGES: usize = 64;
const TEXT_COALESCE_WINDOW: Duration = Duration::from_millis(50);
const TEXT_COALESCE_MAX_BYTES: usize = 16 * 1024;
const MAX_ANSWER_TEXT_BYTES: usize = 256 * 1024;
const MAX_TURN_EVENTS: usize = 500;
const MAX_TURN_STEPS: usize = 100;
const MAX_TURN_ARTIFACTS: usize = 20;
const MAX_STEP_INPUT_BYTES: usize = 32 * 1024;
const MAX_TOOL_NAME_CHARS: usize = 128;
const MAX_CALL_ID_CHARS: usize = 128;
const MAX_ASK_QUESTION_CHARS: usize = 2_000;
const MAX_ASK_OPTIONS: usize = 20;
const MAX_ASK_OPTION_CHARS: usize = 120;
const MAX_CHAT_RESULT_SPEC_BYTES: usize = 64 * 1024;
const MAX_CHAT_RESULT_COLS_BYTES: usize = 128 * 1024;
const DATE_FMT: &[time::format_description::FormatItem<'static>] =
    format_description!("[year]-[month]-[day]");

pub struct TurnLaunch {
    pub project_id: Uuid,
    pub owner_id: Uuid,
    pub chat_id: Uuid,
    pub turn_id: Uuid,
    pub user_id: Uuid,
    pub runner_id: Option<Uuid>,
    pub prompt: String,
    pub emit_running_event: bool,
}

impl TurnLaunch {
    pub fn from_row(
        row: ChatTurnRow,
        project_id: Uuid,
        owner_id: Uuid,
        runner_id: Option<Uuid>,
        emit_running_event: bool,
    ) -> Self {
        Self {
            project_id,
            owner_id,
            chat_id: row.chat_id,
            turn_id: row.id,
            user_id: row.user_id.unwrap_or(owner_id),
            runner_id,
            prompt: row.prompt,
            emit_running_event,
        }
    }
}

pub fn spawn_turn(state: AppState, launch: TurnLaunch) {
    let runner_id = launch.runner_id.unwrap_or_else(Uuid::nil);
    let (reg, cancel) = state.chat_turns.register(
        launch.turn_id,
        launch.project_id,
        launch.chat_id,
        launch.user_id,
        runner_id,
    );
    spawn_turn_with_reg(state, launch, reg, cancel);
}

pub fn spawn_turn_with_reg(
    state: AppState,
    launch: TurnLaunch,
    reg: TurnRegistration,
    cancel: CancellationToken,
) {
    let task_state = state.clone();
    state.connections.spawn(async move {
        let _guard = reg;
        execute_turn(task_state, launch, cancel).await;
    });
}

/// Publishes a previously committed turn event to project browsers with `RunQueries`.
pub async fn publish_live_event(
    state: &AppState,
    project_id: Uuid,
    chat_id: Uuid,
    turn_id: Uuid,
    seq: i32,
    event: ChatTurnStreamEvent,
) {
    let payload = ChatTurnLiveEvent {
        project_id,
        chat_id,
        turn_id,
        seq,
        event,
    };
    state
        .live
        .publish_project(
            &state.db,
            project_id,
            ProjectPermission::RunQueries,
            &payload,
        )
        .await;
}

async fn emit_event(
    state: &AppState,
    project_id: Uuid,
    chat_id: Uuid,
    turn_id: Uuid,
    event: ChatTurnStreamEvent,
    update: EventUpdate<'_>,
) {
    match queries::record_event(&state.db, turn_id, &event, update).await {
        Ok(Some(seq)) => {
            publish_live_event(state, project_id, chat_id, turn_id, seq, event).await;
        }
        Ok(None) => {}
        Err(error) => {
            tracing::warn!(%error, %turn_id, "failed to persist chat turn event");
        }
    }
}

fn empty_update<'a>() -> EventUpdate<'a> {
    EventUpdate {
        append_answer_text: None,
        replace_answer_text: None,
        ask_prompt: None,
        step_started: None,
        step_finished: None,
        new_result: None,
        status: None,
    }
}

enum TextDbSync {
    Append(String),
    Replace(String),
}

struct FlushedText {
    block: u32,
    text: String,
    sync: TextDbSync,
}

struct TurnAccumulator {
    blocks: BTreeMap<u32, String>,
    total_text_bytes: usize,
    pending_block: Option<u32>,
    pending_text: String,
    flush_deadline: Option<Instant>,
    ask_prompt: Option<AskPromptDto>,
    event_count: usize,
    step_count: usize,
    artifact_count: usize,
}

impl TurnAccumulator {
    fn new() -> Self {
        Self {
            blocks: BTreeMap::new(),
            total_text_bytes: 0,
            pending_block: None,
            pending_text: String::new(),
            flush_deadline: None,
            ask_prompt: None,
            event_count: 0,
            step_count: 0,
            artifact_count: 0,
        }
    }

    fn answer_text(&self) -> String {
        let mut out = String::new();
        for text in self.blocks.values() {
            if text.is_empty() {
                continue;
            }
            if !out.is_empty() {
                out.push_str("\n\n");
            }
            out.push_str(text);
        }
        out
    }

    fn can_accept_text(&self, extra_bytes: usize) -> bool {
        let sep_bytes = if self.blocks.is_empty() { 0 } else { 2 };
        self.total_text_bytes
            .saturating_add(self.pending_text.len())
            .saturating_add(extra_bytes)
            .saturating_add(sep_bytes)
            <= MAX_ANSWER_TEXT_BYTES
    }

    fn push_text(&mut self, block: u32, text: &str) -> Option<FlushedText> {
        let flushed = if self.pending_block.is_some_and(|b| b != block) {
            self.take_pending()
        } else {
            None
        };
        self.pending_block = Some(block);
        self.pending_text.push_str(text);
        if self.flush_deadline.is_none() {
            self.flush_deadline = Some(Instant::now() + TEXT_COALESCE_WINDOW);
        }
        flushed
    }

    fn should_flush_immediately(&self) -> bool {
        self.pending_text.len() >= TEXT_COALESCE_MAX_BYTES
    }

    fn take_pending(&mut self) -> Option<FlushedText> {
        self.flush_deadline = None;
        let block = self.pending_block.take()?;
        let text = std::mem::take(&mut self.pending_text);
        if text.is_empty() {
            return None;
        }
        let has_trailing_blocks = self.blocks.range((block + 1)..).any(|(_, v)| !v.is_empty());
        let needs_separator = !self.blocks.get(&block).is_some_and(|v| !v.is_empty())
            && self.blocks.range(..block).any(|(_, v)| !v.is_empty());
        self.blocks.entry(block).or_default().push_str(&text);
        self.total_text_bytes = self.total_text_bytes.saturating_add(text.len());

        let sync = if has_trailing_blocks {
            TextDbSync::Replace(self.answer_text())
        } else if needs_separator {
            self.total_text_bytes = self.total_text_bytes.saturating_add(2);
            TextDbSync::Append(format!("\n\n{text}"))
        } else {
            TextDbSync::Append(text.clone())
        };
        Some(FlushedText { block, text, sync })
    }

    fn remove_block(&mut self, block: u32) -> bool {
        if self.pending_block == Some(block) {
            self.pending_block = None;
            self.pending_text.clear();
            self.flush_deadline = None;
        }
        let removed = self.blocks.remove(&block).is_some();
        if removed {
            self.total_text_bytes = self.answer_text().len();
        }
        removed
    }
}

async fn emit_flushed_text(state: &AppState, launch: &TurnLaunch, flushed: FlushedText) {
    let mut update = empty_update();
    match &flushed.sync {
        TextDbSync::Append(delta) => update.append_answer_text = Some(delta),
        TextDbSync::Replace(full) => update.replace_answer_text = Some(full),
    }
    emit_event(
        state,
        launch.project_id,
        launch.chat_id,
        launch.turn_id,
        ChatTurnStreamEvent::Text {
            block: flushed.block,
            text: flushed.text,
        },
        update,
    )
    .await;
}

async fn flush_pending_text(state: &AppState, launch: &TurnLaunch, acc: &mut TurnAccumulator) {
    if let Some(flushed) = acc.take_pending() {
        emit_flushed_text(state, launch, flushed).await;
    }
}

async fn resolve_active_runner(
    state: &AppState,
    launch: &TurnLaunch,
) -> Result<Uuid, &'static str> {
    let runner_id = match project_runner(&state.db, launch.project_id, launch.owner_id).await {
        Ok(Some(id)) => id,
        Ok(None) => return Err("project_no_runner"),
        Err(_) => return Err("internal_error"),
    };
    let paired = match runner_owned_and_paired(&state.db, runner_id, launch.owner_id).await {
        Ok(ok) => ok,
        Err(_) => return Err("internal_error"),
    };
    if !paired {
        return Err("runner_not_found");
    }
    if state.runners.get(runner_id).is_none() {
        return Err("runner_offline");
    }
    Ok(runner_id)
}

async fn execute_turn(state: AppState, launch: TurnLaunch, cancel: CancellationToken) {
    if require_project_access(
        &state.db,
        launch.user_id,
        launch.project_id,
        ProjectPermission::RunQueries,
    )
    .await
    .is_err()
    {
        finish_turn_with_status(
            &state,
            &launch,
            ChatTurnStatus::Failed,
            Some("forbidden"),
            None,
        )
        .await;
        promote_next(&state, launch.project_id, launch.owner_id, launch.chat_id).await;
        return;
    }

    if launch.emit_running_event {
        let mut update = empty_update();
        update.status = Some(StatusTransition {
            status: ChatTurnStatus::Running,
            error_code: None,
            set_started_at: true,
            set_finished_at: false,
        });
        emit_event(
            &state,
            launch.project_id,
            launch.chat_id,
            launch.turn_id,
            ChatTurnStreamEvent::Running,
            update,
        )
        .await;
    }

    let runner_id = match resolve_active_runner(&state, &launch).await {
        Ok(id) => id,
        Err(code) => {
            finish_turn_with_status(&state, &launch, ChatTurnStatus::Failed, Some(code), None)
                .await;
            promote_next(&state, launch.project_id, launch.owner_id, launch.chat_id).await;
            return;
        }
    };

    let mut acc = TurnAccumulator::new();
    let mut retried_session_lost = false;
    let mut prior_summary: Option<String> = None;

    let (final_status, final_error_code) = loop {
        if cancel.is_cancelled() || state.shutdown.is_cancelled() {
            break (ChatTurnStatus::Cancelled, None);
        }

        let context = build_turn_context(&state, &launch, prior_summary.clone()).await;
        let wire_turn_id = if retried_session_lost {
            Uuid::now_v7()
        } else {
            launch.turn_id
        };
        let req = RunTurn {
            turn_id: wire_turn_id,
            chat_id: launch.chat_id,
            project_id: launch.project_id,
            text: launch.prompt.clone(),
            user_id: Some(launch.user_id),
            context: Some(context),
            tool_groups: Vec::new(),
        };

        match run_single_attempt(&state, runner_id, &launch, req, &mut acc, &cancel).await {
            AttemptOutcome::Completed => {
                flush_pending_text(&state, &launch, &mut acc).await;
                if acc.ask_prompt.is_some() {
                    break (ChatTurnStatus::WaitingUser, None);
                }
                break (ChatTurnStatus::Succeeded, None);
            }
            AttemptOutcome::Cancelled => {
                flush_pending_text(&state, &launch, &mut acc).await;
                break (ChatTurnStatus::Cancelled, None);
            }
            AttemptOutcome::SessionLost if !retried_session_lost => {
                retried_session_lost = true;
                // Discard any text streamed before the lost-session failure and retry once with summary.
                let _ = acc.take_pending();
                let block_ids: Vec<u32> = acc.blocks.keys().copied().collect();
                for block in block_ids {
                    if acc.remove_block(block) {
                        let answer_text = acc.answer_text();
                        let mut update = empty_update();
                        update.replace_answer_text = Some(&answer_text);
                        emit_event(
                            &state,
                            launch.project_id,
                            launch.chat_id,
                            launch.turn_id,
                            ChatTurnStreamEvent::TextRemoved { block },
                            update,
                        )
                        .await;
                    }
                }
                acc.event_count = 0;
                acc.step_count = 0;
                acc.artifact_count = 0;
                prior_summary =
                    queries::load_prior_summary(&state.db, launch.chat_id, launch.turn_id)
                        .await
                        .ok()
                        .flatten();
            }
            AttemptOutcome::SessionLost => {
                flush_pending_text(&state, &launch, &mut acc).await;
                break (
                    ChatTurnStatus::Failed,
                    Some("agent_session_lost".to_owned()),
                );
            }
            AttemptOutcome::Failed(code) => {
                flush_pending_text(&state, &launch, &mut acc).await;
                break (ChatTurnStatus::Failed, Some(code));
            }
        }
    };

    finish_turn_with_status(
        &state,
        &launch,
        final_status,
        final_error_code.as_deref(),
        None,
    )
    .await;

    if final_status != ChatTurnStatus::WaitingUser {
        promote_next(&state, launch.project_id, launch.owner_id, launch.chat_id).await;
    }
}

enum AttemptOutcome {
    Completed,
    Cancelled,
    SessionLost,
    Failed(String),
}

async fn run_single_attempt(
    state: &AppState,
    runner_id: Uuid,
    launch: &TurnLaunch,
    req: RunTurn,
    acc: &mut TurnAccumulator,
    cancel: &CancellationToken,
) -> AttemptOutcome {
    let call = match state.runners.call(runner_id, req, TURN_CALL_TIMEOUT).await {
        Ok(call) => call,
        Err(err) => return map_call_error(err),
    };

    let mut stream_closed = false;
    while !stream_closed {
        let next_event = tokio::select! {
            biased;
            () = cancel.cancelled() => {
                drop(call);
                return AttemptOutcome::Cancelled;
            }
            () = state.shutdown.cancelled() => {
                drop(call);
                return AttemptOutcome::Failed("server_restarted".to_owned());
            }
            () = async {
                match acc.flush_deadline {
                    Some(deadline) => sleep_until(deadline.into()).await,
                    None => std::future::pending::<()>().await,
                }
            }, if acc.flush_deadline.is_some() => {
                flush_pending_text(state, launch, acc).await;
                continue;
            }
            item = call.next() => item,
        };

        match next_event {
            Ok(Some(Item::Event(event))) => {
                let handled = tokio::select! {
                    biased;
                    () = cancel.cancelled() => {
                        drop(call);
                        return AttemptOutcome::Cancelled;
                    }
                    () = state.shutdown.cancelled() => {
                        drop(call);
                        return AttemptOutcome::Failed("server_restarted".to_owned());
                    }
                    res = handle_turn_event(state, runner_id, launch, acc, event) => res,
                };
                if let Err(outcome) = handled {
                    drop(call);
                    return outcome;
                }
            }
            Ok(Some(Item::Data(_))) => {}
            Ok(None) => {
                stream_closed = true;
            }
            Err(err) => {
                drop(call);
                return map_call_error(err);
            }
        }
    }

    let answer = tokio::select! {
        biased;
        () = cancel.cancelled() => return AttemptOutcome::Cancelled,
        () = state.shutdown.cancelled() => return AttemptOutcome::Failed("server_restarted".to_owned()),
        res = call.answer() => res,
    };

    match answer {
        Ok(_) => AttemptOutcome::Completed,
        Err(err) => map_call_error(err),
    }
}

async fn handle_turn_event(
    state: &AppState,
    runner_id: Uuid,
    launch: &TurnLaunch,
    acc: &mut TurnAccumulator,
    event: TurnEvent,
) -> Result<(), AttemptOutcome> {
    if !matches!(event, TurnEvent::Other) {
        acc.event_count = acc.event_count.saturating_add(1);
        if acc.event_count > MAX_TURN_EVENTS {
            return Err(AttemptOutcome::Failed("runner_error".to_owned()));
        }
    }
    match event {
        TurnEvent::Waiting => {
            flush_pending_text(state, launch, acc).await;
            emit_event(
                state,
                launch.project_id,
                launch.chat_id,
                launch.turn_id,
                ChatTurnStreamEvent::Waiting,
                empty_update(),
            )
            .await;
        }
        TurnEvent::Started { model } => {
            flush_pending_text(state, launch, acc).await;
            let model = model.map(|m| m.chars().take(MAX_TOOL_NAME_CHARS).collect());
            emit_event(
                state,
                launch.project_id,
                launch.chat_id,
                launch.turn_id,
                ChatTurnStreamEvent::Started { model },
                empty_update(),
            )
            .await;
        }
        TurnEvent::Text { block, text } => {
            if !acc.can_accept_text(text.len()) {
                flush_pending_text(state, launch, acc).await;
                return Err(AttemptOutcome::Failed("payload_too_large".to_owned()));
            }
            if let Some(flushed) = acc.push_text(block, &text) {
                emit_flushed_text(state, launch, flushed).await;
            }
            if acc.should_flush_immediately() {
                flush_pending_text(state, launch, acc).await;
            }
        }
        TurnEvent::TextRemoved { block } => {
            flush_pending_text(state, launch, acc).await;
            if acc.remove_block(block) {
                let answer_text = acc.answer_text();
                let mut update = empty_update();
                update.replace_answer_text = Some(&answer_text);
                emit_event(
                    state,
                    launch.project_id,
                    launch.chat_id,
                    launch.turn_id,
                    ChatTurnStreamEvent::TextRemoved { block },
                    update,
                )
                .await;
            }
        }
        TurnEvent::ToolStarted {
            call_id,
            tool,
            input,
        } => {
            flush_pending_text(state, launch, acc).await;
            acc.step_count = acc.step_count.saturating_add(1);
            if acc.step_count > MAX_TURN_STEPS {
                return Err(AttemptOutcome::Failed("agent_tool_limit".to_owned()));
            }
            let call_id: String = call_id.chars().take(MAX_CALL_ID_CHARS).collect();
            let tool: String = tool.chars().take(MAX_TOOL_NAME_CHARS).collect();
            let sql = input
                .as_ref()
                .and_then(|v| v.as_object())
                .and_then(|m| m.get("sql"))
                .and_then(|v| v.as_str())
                .filter(|s| s.len() <= MAX_QUERY_SQL_BYTES)
                .map(str::to_owned);
            let run_id = input
                .as_ref()
                .and_then(|v| v.as_object())
                .and_then(|m| m.get("run_id"))
                .and_then(|v| v.as_str())
                .and_then(|s| Uuid::parse_str(s).ok());
            let input = input.filter(|val| {
                serde_json::to_vec(val)
                    .map(|bytes| bytes.len() <= MAX_STEP_INPUT_BYTES)
                    .unwrap_or(false)
            });
            let step_id = Uuid::now_v7();
            let mut update = empty_update();
            update.step_started = Some(StepStarted {
                id: step_id,
                call_id: &call_id,
                tool: &tool,
                input: input.as_ref(),
                sql: sql.as_deref(),
                run_id,
            });
            let event = ChatTurnStreamEvent::ToolStarted {
                call_id: call_id.clone(),
                tool: tool.clone(),
                input: input.clone(),
                sql: sql.clone(),
            };
            emit_event(
                state,
                launch.project_id,
                launch.chat_id,
                launch.turn_id,
                event,
                update,
            )
            .await;
        }
        TurnEvent::ToolFinished { call_id, ok } => {
            flush_pending_text(state, launch, acc).await;
            let call_id: String = call_id.chars().take(MAX_CALL_ID_CHARS).collect();
            let mut update = empty_update();
            update.step_finished = Some((&call_id, ok));
            let event = ChatTurnStreamEvent::ToolFinished {
                call_id: call_id.clone(),
                ok,
            };
            emit_event(
                state,
                launch.project_id,
                launch.chat_id,
                launch.turn_id,
                event,
                update,
            )
            .await;
        }
        TurnEvent::Retrying { after_ms } => {
            flush_pending_text(state, launch, acc).await;
            emit_event(
                state,
                launch.project_id,
                launch.chat_id,
                launch.turn_id,
                ChatTurnStreamEvent::Retrying { after_ms },
                empty_update(),
            )
            .await;
        }
        TurnEvent::Artifact {
            kind,
            run_id,
            saved_query_id,
            title,
            spec,
        } => {
            flush_pending_text(state, launch, acc).await;
            acc.artifact_count = acc.artifact_count.saturating_add(1);
            if acc.artifact_count > MAX_TURN_ARTIFACTS {
                return Err(AttemptOutcome::Failed("runner_error".to_owned()));
            }
            let spec_bytes = serde_json::to_vec(&spec)
                .map(|bytes| bytes.len())
                .unwrap_or(usize::MAX);
            if spec_bytes > MAX_CHAT_RESULT_SPEC_BYTES {
                return Err(AttemptOutcome::Failed("runner_error".to_owned()));
            }
            let pulled = match pull_chat_result(
                state,
                runner_id,
                launch.project_id,
                run_id,
                spec_bytes,
            )
            .await
            {
                Ok(pulled) => pulled,
                Err(CallError::Disconnected) => {
                    return Err(AttemptOutcome::Failed("runner_offline".to_owned()));
                }
                Err(err) => {
                    tracing::warn!(%run_id, ?err, "failed to pull chat artifact rows from runner");
                    PulledResult {
                        columns: Vec::new(),
                        rows: Vec::new(),
                        truncated: true,
                    }
                }
            };

            let result_id = Uuid::now_v7();
            let clean_title: String = title
                .trim()
                .chars()
                .take(MAX_DASHBOARD_TITLE_CHARS)
                .collect();
            let row_count = i32::try_from(pulled.rows.len()).unwrap_or(i32::MAX);
            let rows_value = Value::Array(pulled.rows);

            let mut update = empty_update();
            update.new_result = Some(NewChatResult {
                id: result_id,
                kind,
                title: &clean_title,
                spec: &spec,
                columns: &pulled.columns,
                rows: &rows_value,
                row_count,
                truncated: pulled.truncated,
            });
            let event = ChatTurnStreamEvent::Artifact {
                result_id,
                kind,
                run_id,
                saved_query_id,
                title: clean_title.clone(),
                spec: spec.clone(),
                columns: pulled.columns.clone(),
                row_count,
                truncated: pulled.truncated,
            };

            emit_event(
                state,
                launch.project_id,
                launch.chat_id,
                launch.turn_id,
                event,
                update,
            )
            .await;
        }
        TurnEvent::AskUser { question, options } => {
            flush_pending_text(state, launch, acc).await;
            let question: String = question
                .trim()
                .chars()
                .take(MAX_ASK_QUESTION_CHARS)
                .collect();
            let options: Vec<String> = options
                .into_iter()
                .map(|opt| {
                    opt.trim()
                        .chars()
                        .take(MAX_ASK_OPTION_CHARS)
                        .collect::<String>()
                })
                .filter(|opt| !opt.is_empty())
                .take(MAX_ASK_OPTIONS)
                .collect();
            let ask = AskPromptDto {
                question: question.clone(),
                options: options.clone(),
            };
            acc.ask_prompt = Some(ask.clone());
            let mut update = empty_update();
            update.ask_prompt = Some(&ask);
            emit_event(
                state,
                launch.project_id,
                launch.chat_id,
                launch.turn_id,
                ChatTurnStreamEvent::AskUser { question, options },
                update,
            )
            .await;
        }
        TurnEvent::Other => {}
    }
    Ok(())
}

struct PulledResult {
    columns: Vec<QueryColumnDto>,
    rows: Vec<Value>,
    truncated: bool,
}

async fn pull_chat_result(
    state: &AppState,
    runner_id: Uuid,
    project_id: Uuid,
    run_id: Uuid,
    spec_bytes: usize,
) -> Result<PulledResult, CallError> {
    tokio::time::timeout(
        MAX_RESULT_PULL_DURATION,
        pull_chat_result_inner(state, runner_id, project_id, run_id, spec_bytes),
    )
    .await
    .map_err(|_| CallError::DeadlineExceeded)?
}

async fn pull_chat_result_inner(
    state: &AppState,
    runner_id: Uuid,
    project_id: Uuid,
    run_id: Uuid,
    spec_bytes: usize,
) -> Result<PulledResult, CallError> {
    let mut columns: Option<Vec<QueryColumnDto>> = None;
    let mut rows: Vec<Value> = Vec::new();
    let mut total_bytes: usize = spec_bytes.saturating_add(2); // `[]` for rows
    let mut truncated = false;
    let mut offset: u64 = 0;

    for _ in 0..MAX_RESULT_PAGES {
        let call = state
            .runners
            .call(
                runner_id,
                ReadRows {
                    project_id,
                    run_id,
                    offset,
                    limit: MAX_PAGE_ROWS,
                },
                READ_ROWS_TIMEOUT,
            )
            .await?;

        let mut stream = PageStream::new(MAX_PAGE_ROWS);
        loop {
            match call.next().await? {
                Some(Item::Data(chunk)) => {
                    if stream.push(&chunk).is_err() {
                        drop(call);
                        return Err(CallError::InvalidAnswer);
                    }
                }
                Some(Item::Event(_)) => {}
                None => break,
            }
        }
        let page = call.answer().await?;
        let (page_cols, page_rows) = stream.finish().map_err(|_| CallError::InvalidAnswer)?;
        if columns.is_none() {
            let cols_bytes = serde_json::to_vec(&page_cols)
                .map(|bytes| bytes.len())
                .unwrap_or(usize::MAX);
            if cols_bytes > MAX_CHAT_RESULT_COLS_BYTES
                || total_bytes.saturating_add(cols_bytes) > MAX_CHAT_RESULT_BYTES
            {
                return Err(CallError::InvalidAnswer);
            }
            total_bytes = total_bytes.saturating_add(cols_bytes);
            columns = Some(page_cols);
        }

        if page_rows.is_empty() && !page.complete {
            return Err(CallError::InvalidAnswer);
        }

        for raw in page_rows {
            if rows.len() >= MAX_CHAT_RESULT_ROWS {
                truncated = true;
                break;
            }
            let raw_str = raw.get();
            let extra = raw_str.len() + usize::from(!rows.is_empty());
            if total_bytes.saturating_add(extra) > MAX_CHAT_RESULT_BYTES {
                truncated = true;
                break;
            }
            let parsed: Value =
                serde_json::from_str(raw_str).map_err(|_| CallError::InvalidAnswer)?;
            total_bytes += extra;
            rows.push(parsed);
        }

        if truncated || page.complete {
            break;
        }
        let Some(next) = page.next_offset else {
            break;
        };
        if next <= offset {
            return Err(CallError::InvalidAnswer);
        }
        if rows.len() >= MAX_CHAT_RESULT_ROWS {
            truncated = true;
            break;
        }
        offset = next;
    }

    if !truncated && rows.len() >= MAX_CHAT_RESULT_ROWS {
        truncated = true;
    }

    if !truncated
        && queries::query_run_was_cut(&state.db, project_id, run_id)
            .await
            .unwrap_or(false)
    {
        truncated = true;
    }

    Ok(PulledResult {
        columns: columns.unwrap_or_default(),
        rows,
        truncated,
    })
}

async fn build_turn_context(
    state: &AppState,
    launch: &TurnLaunch,
    prior_summary: Option<String>,
) -> TurnContext {
    let sources = queries::load_turn_sources(&state.db, launch.project_id)
        .await
        .unwrap_or_default();
    let language = queries::load_user_language(&state.db, launch.user_id)
        .await
        .ok()
        .flatten();
    let utc_date = OffsetDateTime::now_utc().date().format(DATE_FMT).ok();
    TurnContext {
        sources,
        language,
        utc_date,
        prior_summary,
    }
}

fn map_call_error(err: CallError) -> AttemptOutcome {
    match err {
        CallError::Disconnected => AttemptOutcome::Failed("runner_offline".to_owned()),
        CallError::Busy | CallError::TooSlow => AttemptOutcome::Failed("runner_busy".to_owned()),
        CallError::DeadlineExceeded => AttemptOutcome::Failed("runner_timeout".to_owned()),
        CallError::TooLarge => AttemptOutcome::Failed("payload_too_large".to_owned()),
        CallError::InvalidAnswer => AttemptOutcome::Failed("runner_error".to_owned()),
        CallError::Failed(failure) => {
            if failure.code == "agent_session_lost" {
                AttemptOutcome::SessionLost
            } else if failure.code == Failure::CANCELLED {
                AttemptOutcome::Cancelled
            } else if failure.code == Failure::UNKNOWN_KIND {
                AttemptOutcome::Failed("runner_outdated".to_owned())
            } else if failure.code == Failure::OVERLOADED {
                AttemptOutcome::Failed("runner_busy".to_owned())
            } else if failure.code == Failure::DEADLINE_EXCEEDED {
                AttemptOutcome::Failed("runner_timeout".to_owned())
            } else {
                AttemptOutcome::Failed(failure.code)
            }
        }
    }
}

async fn finish_turn_with_status(
    state: &AppState,
    launch: &TurnLaunch,
    status: ChatTurnStatus,
    error_code: Option<&str>,
    replace_answer_text: Option<&str>,
) {
    let event = ChatTurnStreamEvent::Finished {
        status,
        error_code: error_code.map(str::to_owned),
    };
    let mut update = empty_update();
    update.replace_answer_text = replace_answer_text;
    update.status = Some(StatusTransition {
        status,
        error_code,
        set_started_at: false,
        set_finished_at: true,
    });
    emit_event(
        state,
        launch.project_id,
        launch.chat_id,
        launch.turn_id,
        event,
        update,
    )
    .await;
}

pub async fn promote_next(state: &AppState, project_id: Uuid, owner_id: Uuid, chat_id: Uuid) {
    let Ok(Some(next_row)) = queries::promote_next_queued_turn(&state.db, chat_id).await else {
        return;
    };
    let runner_id = project_runner(&state.db, project_id, owner_id)
        .await
        .ok()
        .flatten();
    let launch = TurnLaunch::from_row(next_row, project_id, owner_id, runner_id, true);
    spawn_turn(state.clone(), launch);
}
