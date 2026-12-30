use std::collections::HashMap;

use axum::{
    Json,
    extract::{Path, Query, State, rejection::QueryRejection},
    http::StatusCode,
};
use uuid::Uuid;

use super::{
    deletions,
    queries::{self, CancelTurnOutcome, EnqueueTurnOutcome, RetryTurnOutcome},
    turns::{self, TurnLaunch},
    types::{
        ChatDetail, ChatResultDto, ChatStepDto, ChatSummary, ChatTurnDto, ChatTurnStreamEvent,
        CreateChat, ListEventsQuery, MAX_CHAT_PROMPT_BYTES, MAX_DASHBOARD_TITLE_CHARS, SendMessage,
        SendMessageResponse, TurnEventsPage,
    },
};
use crate::{
    error::{ApiError, ErrorBody},
    features::{
        accounts::CurrentUser,
        projects::{ProjectPermission, require_project_access},
        sources::{project_runner, require_project_runner},
    },
    state::AppState,
};

fn not_found() -> ApiError {
    ApiError::from_status(StatusCode::NOT_FOUND)
}

fn validate_title(raw: Option<String>) -> Result<String, ApiError> {
    let Some(raw) = raw else {
        return Ok(String::new());
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    if trimmed.chars().count() > MAX_DASHBOARD_TITLE_CHARS || trimmed.chars().any(char::is_control)
    {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "chat_title_invalid"));
    }
    Ok(trimmed.to_owned())
}

fn validate_prompt(raw: &str) -> Result<String, ApiError> {
    if raw.len() > MAX_CHAT_PROMPT_BYTES {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "chat_message_too_large",
        ));
    }
    if raw.contains('\0') || raw.trim().is_empty() {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "invalid_request"));
    }
    Ok(raw.to_owned())
}

async fn require_online_runner(
    state: &AppState,
    project_id: Uuid,
    owner_id: Uuid,
) -> Result<Uuid, ApiError> {
    let runner_id = require_project_runner(state, project_id, owner_id).await?;
    if state.runners.get(runner_id).is_none() {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "runner_offline",
        ));
    }
    Ok(runner_id)
}

/// Lists chats (1:1 with dashboards) in a project, newest updated first.
#[utoipa::path(
    get,
    path = "/api/v1/projects/{project_id}/chats",
    params(("project_id" = Uuid, Path)),
    responses((status = OK, body = [ChatSummary]), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn list_chats(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(project_id): Path<Uuid>,
) -> Result<Json<Vec<ChatSummary>>, ApiError> {
    let access = require_project_access(
        &state.db,
        user.id,
        project_id,
        ProjectPermission::RunQueries,
    )
    .await?;

    let rows = queries::list_chats(&state.db, access.project_id).await?;
    Ok(Json(rows.into_iter().map(ChatSummary::from).collect()))
}

/// Creates a new chat and its 1:1 dashboard in the project.
#[utoipa::path(
    post,
    path = "/api/v1/projects/{project_id}/chats",
    params(("project_id" = Uuid, Path)),
    request_body = Option<CreateChat>,
    responses((status = CREATED, body = ChatSummary), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn create_chat(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(project_id): Path<Uuid>,
    body: Option<Json<CreateChat>>,
) -> Result<(StatusCode, Json<ChatSummary>), ApiError> {
    let access = require_project_access(
        &state.db,
        user.id,
        project_id,
        ProjectPermission::RunQueries,
    )
    .await?;

    let title = validate_title(body.and_then(|Json(b)| b.title))?;
    let runner_id = project_runner(&state.db, access.project_id, access.owner_id).await?;
    let chat =
        queries::create_chat(&state.db, access.project_id, runner_id, user.id, &title).await?;
    Ok((StatusCode::CREATED, Json(ChatSummary::from(chat))))
}

/// Returns a chat, its turns, tool steps, and stored results (works offline).
#[utoipa::path(
    get,
    path = "/api/v1/projects/{project_id}/chats/{chat_id}",
    params(("project_id" = Uuid, Path), ("chat_id" = Uuid, Path)),
    responses((status = OK, body = ChatDetail), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn get_chat(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((project_id, chat_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<ChatDetail>, ApiError> {
    let access = require_project_access(
        &state.db,
        user.id,
        project_id,
        ProjectPermission::RunQueries,
    )
    .await?;

    let Some((chat_row, turn_rows, step_rows, result_rows)) =
        queries::get_chat_detail(&state.db, access.project_id, chat_id).await?
    else {
        return Err(not_found());
    };

    let mut steps_by_turn: HashMap<Uuid, Vec<ChatStepDto>> = HashMap::new();
    for step in step_rows {
        steps_by_turn
            .entry(step.turn_id)
            .or_default()
            .push(ChatStepDto::from(step));
    }

    let mut results_by_turn: HashMap<Uuid, Vec<ChatResultDto>> = HashMap::new();
    for res in result_rows {
        results_by_turn
            .entry(res.turn_id)
            .or_default()
            .push(ChatResultDto::from(res));
    }

    let turns = turn_rows
        .into_iter()
        .map(|turn| {
            let steps = steps_by_turn.remove(&turn.id).unwrap_or_default();
            let results = results_by_turn.remove(&turn.id).unwrap_or_default();
            ChatTurnDto::from_row(turn, steps, results)
        })
        .collect();

    Ok(Json(ChatDetail {
        chat: ChatSummary::from(chat_row),
        turns,
    }))
}

/// Deletes a chat, its 1:1 dashboard, messages, results, and runner agent session.
#[utoipa::path(
    delete,
    path = "/api/v1/projects/{project_id}/chats/{chat_id}",
    params(("project_id" = Uuid, Path), ("chat_id" = Uuid, Path)),
    responses((status = NO_CONTENT), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn delete_chat(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((project_id, chat_id)): Path<(Uuid, Uuid)>,
) -> Result<StatusCode, ApiError> {
    let access = require_project_access(
        &state.db,
        user.id,
        project_id,
        ProjectPermission::RunQueries,
    )
    .await?;

    let Some((deletion_id, runner_id)) =
        queries::delete_chat(&state.db, access.project_id, chat_id).await?
    else {
        return Err(not_found());
    };
    state.chat_turns.cancel_chat(access.project_id, chat_id);

    if let Some(runner_id) = runner_id {
        let bg_state = state.clone();
        if state.runners.get(runner_id).is_some() {
            let _ = deletions::flush_one_deletion(&bg_state, deletion_id, runner_id, chat_id).await;
        } else {
            state.connections.spawn(async move {
                deletions::flush_one_deletion(&bg_state, deletion_id, runner_id, chat_id).await;
            });
        }
    }

    Ok(StatusCode::NO_CONTENT)
}

/// Sends a message to a chat (or answers a pending `ask_user` prompt), queueing if a turn is
/// already running.
#[utoipa::path(
    post,
    path = "/api/v1/projects/{project_id}/chats/{chat_id}/messages",
    params(("project_id" = Uuid, Path), ("chat_id" = Uuid, Path)),
    request_body = SendMessage,
    responses((status = ACCEPTED, body = SendMessageResponse), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn send_message(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((project_id, chat_id)): Path<(Uuid, Uuid)>,
    Json(body): Json<SendMessage>,
) -> Result<(StatusCode, Json<SendMessageResponse>), ApiError> {
    let access = require_project_access(
        &state.db,
        user.id,
        project_id,
        ProjectPermission::RunQueries,
    )
    .await?;

    let prompt = validate_prompt(&body.text)?;
    let runner_id = require_online_runner(&state, access.project_id, access.owner_id).await?;
    let turn_id = Uuid::now_v7();
    let (reg, cancel) =
        state
            .chat_turns
            .register(turn_id, access.project_id, chat_id, user.id, runner_id);

    match queries::enqueue_or_start_turn(
        &state.db,
        turn_id,
        access.project_id,
        chat_id,
        runner_id,
        user.id,
        &prompt,
    )
    .await?
    {
        EnqueueTurnOutcome::ChatNotFound => Err(not_found()),
        EnqueueTurnOutcome::TooManyQueued => Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "too_many_queued_messages",
        )),
        EnqueueTurnOutcome::Queued {
            mut turn,
            title,
            title_updated,
        } => {
            if title_updated {
                let event = ChatTurnStreamEvent::TitleUpdated {
                    title: title.clone(),
                };
                if let Ok(Some(seq)) = queries::record_event(
                    &state.db,
                    turn.id,
                    &event,
                    queries::EventUpdate {
                        append_answer_text: None,
                        replace_answer_text: None,
                        ask_prompt: None,
                        step_started: None,
                        step_finished: None,
                        new_result: None,
                        status: None,
                    },
                )
                .await
                {
                    turn.last_seq = seq;
                    turns::publish_live_event(
                        &state,
                        access.project_id,
                        chat_id,
                        turn.id,
                        seq,
                        event,
                    )
                    .await;
                }
            }
            Ok((
                StatusCode::ACCEPTED,
                Json(SendMessageResponse {
                    chat_id,
                    title,
                    turn: ChatTurnDto::from_row(*turn, Vec::new(), Vec::new()),
                }),
            ))
        }
        EnqueueTurnOutcome::Started {
            mut turn,
            title,
            title_updated,
            resolved_waiting_turn,
        } => {
            if let Some(resolved) = resolved_waiting_turn {
                turns::publish_live_event(
                    &state,
                    access.project_id,
                    chat_id,
                    resolved.turn_id,
                    resolved.seq,
                    resolved.event,
                )
                .await;
            }
            if title_updated {
                let event = ChatTurnStreamEvent::TitleUpdated {
                    title: title.clone(),
                };
                if let Ok(Some(seq)) = queries::record_event(
                    &state.db,
                    turn.id,
                    &event,
                    queries::EventUpdate {
                        append_answer_text: None,
                        replace_answer_text: None,
                        ask_prompt: None,
                        step_started: None,
                        step_finished: None,
                        new_result: None,
                        status: None,
                    },
                )
                .await
                {
                    turn.last_seq = seq;
                    turns::publish_live_event(
                        &state,
                        access.project_id,
                        chat_id,
                        turn.id,
                        seq,
                        event,
                    )
                    .await;
                }
            }
            let turn_dto = ChatTurnDto::from_row(*turn, Vec::new(), Vec::new());
            turns::spawn_turn_with_reg(
                state,
                TurnLaunch {
                    project_id: access.project_id,
                    owner_id: access.owner_id,
                    chat_id,
                    turn_id: turn_dto.id,
                    user_id: user.id,
                    runner_id: Some(runner_id),
                    prompt,
                    emit_running_event: false,
                },
                reg,
                cancel,
            );
            Ok((
                StatusCode::ACCEPTED,
                Json(SendMessageResponse {
                    chat_id,
                    title,
                    turn: turn_dto,
                }),
            ))
        }
    }
}

/// Cancels a running or waiting turn, or removes a queued message from the queue.
#[utoipa::path(
    delete,
    path = "/api/v1/projects/{project_id}/chats/{chat_id}/turns/{turn_id}",
    params(("project_id" = Uuid, Path), ("chat_id" = Uuid, Path), ("turn_id" = Uuid, Path)),
    responses((status = NO_CONTENT), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn cancel_or_dequeue_turn(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((project_id, chat_id, turn_id)): Path<(Uuid, Uuid, Uuid)>,
) -> Result<StatusCode, ApiError> {
    let access = require_project_access(
        &state.db,
        user.id,
        project_id,
        ProjectPermission::RunQueries,
    )
    .await?;

    match queries::cancel_or_dequeue_turn(&state.db, access.project_id, chat_id, turn_id).await? {
        CancelTurnOutcome::NotFound => Err(not_found()),
        CancelTurnOutcome::Dequeued | CancelTurnOutcome::AlreadyFinished => {
            Ok(StatusCode::NO_CONTENT)
        }
        CancelTurnOutcome::Running => {
            state.chat_turns.cancel_turn(turn_id);
            Ok(StatusCode::NO_CONTENT)
        }
        CancelTurnOutcome::WaitingUserCancelled {
            seq,
            event,
            promoted,
        } => {
            turns::publish_live_event(&state, access.project_id, chat_id, turn_id, seq, event)
                .await;
            if let Some(next) = promoted {
                let runner_id = project_runner(&state.db, access.project_id, access.owner_id)
                    .await
                    .ok()
                    .flatten();
                turns::spawn_turn(
                    state,
                    TurnLaunch::from_row(
                        *next,
                        access.project_id,
                        access.owner_id,
                        runner_id,
                        true,
                    ),
                );
            }
            Ok(StatusCode::NO_CONTENT)
        }
    }
}

/// Retries a failed or cancelled turn.
#[utoipa::path(
    post,
    path = "/api/v1/projects/{project_id}/chats/{chat_id}/turns/{turn_id}/retry",
    params(("project_id" = Uuid, Path), ("chat_id" = Uuid, Path), ("turn_id" = Uuid, Path)),
    responses((status = ACCEPTED, body = ChatTurnDto), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn retry_turn(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((project_id, chat_id, turn_id)): Path<(Uuid, Uuid, Uuid)>,
) -> Result<(StatusCode, Json<ChatTurnDto>), ApiError> {
    let access = require_project_access(
        &state.db,
        user.id,
        project_id,
        ProjectPermission::RunQueries,
    )
    .await?;

    let runner_id = require_online_runner(&state, access.project_id, access.owner_id).await?;
    let (reg, cancel) =
        state
            .chat_turns
            .register(turn_id, access.project_id, chat_id, user.id, runner_id);

    match queries::retry_turn(
        &state.db,
        access.project_id,
        chat_id,
        turn_id,
        user.id,
        runner_id,
    )
    .await?
    {
        RetryTurnOutcome::NotFound => Err(not_found()),
        RetryTurnOutcome::NotRetryable => Err(ApiError::new(
            StatusCode::CONFLICT,
            "chat_turn_not_retryable",
        )),
        RetryTurnOutcome::ChatWaitingUser => {
            Err(ApiError::new(StatusCode::CONFLICT, "agent_chat_busy"))
        }
        RetryTurnOutcome::Queued(row) => Ok((
            StatusCode::ACCEPTED,
            Json(ChatTurnDto::from_row(*row, Vec::new(), Vec::new())),
        )),
        RetryTurnOutcome::Started(row) => {
            let launch = TurnLaunch {
                project_id: access.project_id,
                owner_id: access.owner_id,
                chat_id: row.chat_id,
                turn_id: row.id,
                user_id: row.user_id.unwrap_or(user.id),
                runner_id: Some(runner_id),
                prompt: row.prompt.clone(),
                emit_running_event: false,
            };
            let turn_dto = ChatTurnDto::from_row(*row, Vec::new(), Vec::new());
            turns::spawn_turn_with_reg(state, launch, reg, cancel);
            Ok((StatusCode::ACCEPTED, Json(turn_dto)))
        }
    }
}

/// Replays sequenced turn events emitted after `after_seq` for WebSocket reconnect/reload
/// catch-up.
#[utoipa::path(
    get,
    path = "/api/v1/projects/{project_id}/chats/{chat_id}/turns/{turn_id}/events",
    params(
        ("project_id" = Uuid, Path),
        ("chat_id" = Uuid, Path),
        ("turn_id" = Uuid, Path),
        ("after_seq" = Option<i32>, Query),
    ),
    responses((status = OK, body = TurnEventsPage), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn list_turn_events(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((project_id, chat_id, turn_id)): Path<(Uuid, Uuid, Uuid)>,
    query: Result<Query<ListEventsQuery>, QueryRejection>,
) -> Result<Json<TurnEventsPage>, ApiError> {
    let access = require_project_access(
        &state.db,
        user.id,
        project_id,
        ProjectPermission::RunQueries,
    )
    .await?;

    let Query(params) =
        query.map_err(|_| ApiError::new(StatusCode::BAD_REQUEST, "invalid_request"))?;
    let after_seq = params.after_seq.unwrap_or(0);
    if after_seq < 0 {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "invalid_request"));
    }

    let Some((status, last_seq, events)) =
        queries::list_turn_events(&state.db, access.project_id, chat_id, turn_id, after_seq)
            .await?
    else {
        return Err(not_found());
    };

    Ok(Json(TurnEventsPage {
        turn_id,
        status,
        last_seq,
        events,
    }))
}

/// Returns a stored chat table/chart result (up to 1,000 rows / 1 MB).
#[utoipa::path(
    get,
    path = "/api/v1/projects/{project_id}/chats/{chat_id}/results/{result_id}",
    params(
        ("project_id" = Uuid, Path),
        ("chat_id" = Uuid, Path),
        ("result_id" = Uuid, Path),
    ),
    responses((status = OK, body = ChatResultDto), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn get_chat_result(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((project_id, chat_id, result_id)): Path<(Uuid, Uuid, Uuid)>,
) -> Result<Json<ChatResultDto>, ApiError> {
    let access = require_project_access(
        &state.db,
        user.id,
        project_id,
        ProjectPermission::RunQueries,
    )
    .await?;

    let row = queries::find_result(&state.db, access.project_id, chat_id, result_id)
        .await?
        .ok_or_else(not_found)?;
    Ok(Json(ChatResultDto::from(row)))
}
