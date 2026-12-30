use data2dash_protocol::{
    agent_tools::{ArtifactKind, ChartSpec},
    agents::TurnSource,
};
use serde_json::Value;
use sqlx::{PgPool, Postgres, Transaction};
use time::OffsetDateTime;
use uuid::Uuid;

use super::types::{
    AskPromptDto, ChatTurnStatus, ChatTurnStreamEvent, MAX_AUTO_TITLE_CHARS,
    MAX_DASHBOARD_TITLE_CHARS, MAX_QUEUED_TURNS_PER_CHAT, SequencedTurnEvent,
};
use crate::features::queries::QueryColumnDto;

pub struct ChatRow {
    pub id: Uuid,
    pub project_id: Uuid,
    pub dashboard_id: Uuid,
    pub title: String,
    pub created_by: Option<Uuid>,
    pub created_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,
}

pub struct ChatTurnRow {
    pub id: Uuid,
    pub chat_id: Uuid,
    pub user_id: Option<Uuid>,
    pub status: String,
    pub prompt: String,
    pub answer_text: String,
    pub ask_prompt: Option<Value>,
    pub error_code: Option<String>,
    pub position: i32,
    pub last_seq: i32,
    pub created_at: OffsetDateTime,
    pub started_at: Option<OffsetDateTime>,
    pub finished_at: Option<OffsetDateTime>,
}

pub struct ChatStepRow {
    pub id: Uuid,
    pub turn_id: Uuid,
    pub seq: i32,
    pub call_id: String,
    pub tool: String,
    pub input: Option<Value>,
    pub ok: Option<bool>,
    pub sql: Option<String>,
    pub run_id: Option<Uuid>,
    pub created_at: OffsetDateTime,
}

pub struct ChatResultRow {
    pub id: Uuid,
    pub turn_id: Uuid,
    pub kind: String,
    pub title: String,
    pub spec: Value,
    pub columns: Value,
    pub rows: Value,
    pub row_count: i32,
    pub truncated: bool,
    pub created_at: OffsetDateTime,
}

pub struct PendingChatDeletionRow {
    pub id: Uuid,
    pub runner_id: Uuid,
    pub chat_id: Uuid,
}

pub enum EnqueueTurnOutcome {
    ChatNotFound,
    TooManyQueued,
    Started {
        turn: Box<ChatTurnRow>,
        title: String,
        title_updated: bool,
        resolved_waiting_turn: Option<WaitingResolved>,
    },
    Queued {
        turn: Box<ChatTurnRow>,
        title: String,
        title_updated: bool,
    },
}

pub struct WaitingResolved {
    pub turn_id: Uuid,
    pub seq: i32,
    pub event: ChatTurnStreamEvent,
}

pub enum CancelTurnOutcome {
    NotFound,
    Dequeued,
    Running,
    WaitingUserCancelled {
        seq: i32,
        event: ChatTurnStreamEvent,
        promoted: Option<Box<ChatTurnRow>>,
    },
    AlreadyFinished,
}

pub enum RetryTurnOutcome {
    NotFound,
    NotRetryable,
    ChatWaitingUser,
    Started(Box<ChatTurnRow>),
    Queued(Box<ChatTurnRow>),
}

pub struct EventUpdate<'a> {
    pub append_answer_text: Option<&'a str>,
    pub replace_answer_text: Option<&'a str>,
    pub ask_prompt: Option<&'a AskPromptDto>,
    pub step_started: Option<StepStarted<'a>>,
    pub step_finished: Option<(&'a str, bool)>,
    pub new_result: Option<NewChatResult<'a>>,
    pub status: Option<StatusTransition<'a>>,
}

pub struct StepStarted<'a> {
    pub id: Uuid,
    pub call_id: &'a str,
    pub tool: &'a str,
    pub input: Option<&'a Value>,
    pub sql: Option<&'a str>,
    pub run_id: Option<Uuid>,
}

pub struct NewChatResult<'a> {
    pub id: Uuid,
    pub kind: ArtifactKind,
    pub title: &'a str,
    pub spec: &'a ChartSpec,
    pub columns: &'a [QueryColumnDto],
    pub rows: &'a Value,
    pub row_count: i32,
    pub truncated: bool,
}

pub struct StatusTransition<'a> {
    pub status: ChatTurnStatus,
    pub error_code: Option<&'a str>,
    pub set_started_at: bool,
    pub set_finished_at: bool,
}

pub async fn list_chats(db: &PgPool, project_id: Uuid) -> Result<Vec<ChatRow>, sqlx::Error> {
    sqlx::query_as!(
        ChatRow,
        "SELECT c.id, c.project_id, c.dashboard_id, d.title,
                c.created_by, c.created_at, c.updated_at
         FROM chats c
         JOIN dashboards d ON d.id = c.dashboard_id
         WHERE c.project_id = $1
         ORDER BY c.updated_at DESC, c.id DESC",
        project_id
    )
    .fetch_all(db)
    .await
}

pub async fn create_chat(
    db: &PgPool,
    project_id: Uuid,
    runner_id: Option<Uuid>,
    created_by: Uuid,
    title: &str,
) -> Result<ChatRow, sqlx::Error> {
    let dashboard_id = Uuid::now_v7();
    let chat_id = Uuid::now_v7();
    let mut tx = db.begin().await?;

    sqlx::query!(
        "INSERT INTO dashboards (id, project_id, title, created_by)
         VALUES ($1, $2, $3, $4)",
        dashboard_id,
        project_id,
        title,
        created_by
    )
    .execute(&mut *tx)
    .await?;

    let chat = sqlx::query_as!(
        ChatRow,
        "WITH inserted AS (
             INSERT INTO chats (id, project_id, dashboard_id, runner_id, created_by)
             VALUES ($1, $2, $3, $4, $5)
             RETURNING id, project_id, dashboard_id, created_by, created_at, updated_at
         )
         SELECT i.id, i.project_id, i.dashboard_id, $6::text AS \"title!\",
                i.created_by, i.created_at, i.updated_at
         FROM inserted i",
        chat_id,
        project_id,
        dashboard_id,
        runner_id,
        created_by,
        title
    )
    .fetch_one(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(chat)
}

pub async fn get_chat_detail(
    db: &PgPool,
    project_id: Uuid,
    chat_id: Uuid,
) -> Result<
    Option<(
        ChatRow,
        Vec<ChatTurnRow>,
        Vec<ChatStepRow>,
        Vec<ChatResultRow>,
    )>,
    sqlx::Error,
> {
    let mut tx = db.begin().await?;
    let Some(chat) = sqlx::query_as!(
        ChatRow,
        "SELECT c.id, c.project_id, c.dashboard_id, d.title,
                c.created_by, c.created_at, c.updated_at
         FROM chats c
         JOIN dashboards d ON d.id = c.dashboard_id
         WHERE c.id = $1 AND c.project_id = $2",
        chat_id,
        project_id
    )
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(None);
    };

    let turns = sqlx::query_as!(
        ChatTurnRow,
        "SELECT id, chat_id, user_id, status, prompt, answer_text, ask_prompt,
                error_code, position, last_seq, created_at, started_at, finished_at
         FROM chat_turns
         WHERE chat_id = $1
         ORDER BY position ASC, created_at ASC, id ASC",
        chat_id
    )
    .fetch_all(&mut *tx)
    .await?;

    let steps = sqlx::query_as!(
        ChatStepRow,
        "SELECT s.id, s.turn_id, s.seq, s.call_id, s.tool, s.input, s.ok, s.sql,
                s.run_id, s.created_at
         FROM chat_steps s
         JOIN chat_turns t ON t.id = s.turn_id
         WHERE t.chat_id = $1
         ORDER BY s.seq ASC, s.created_at ASC, s.id ASC",
        chat_id
    )
    .fetch_all(&mut *tx)
    .await?;

    let results = sqlx::query_as!(
        ChatResultRow,
        "SELECT r.id, r.turn_id, r.kind, r.title, r.spec, r.columns, r.rows,
                r.row_count, r.truncated, r.created_at
         FROM chat_results r
         JOIN chat_turns t ON t.id = r.turn_id
         WHERE t.chat_id = $1
         ORDER BY r.created_at ASC, r.id ASC",
        chat_id
    )
    .fetch_all(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(Some((chat, turns, steps, results)))
}

pub async fn find_result(
    db: &PgPool,
    project_id: Uuid,
    chat_id: Uuid,
    result_id: Uuid,
) -> Result<Option<ChatResultRow>, sqlx::Error> {
    sqlx::query_as!(
        ChatResultRow,
        "SELECT r.id, r.turn_id, r.kind, r.title, r.spec, r.columns, r.rows,
                r.row_count, r.truncated, r.created_at
         FROM chat_results r
         JOIN chat_turns t ON t.id = r.turn_id
         JOIN chats c ON c.id = t.chat_id
         WHERE r.id = $1 AND t.chat_id = $2 AND c.project_id = $3",
        result_id,
        chat_id,
        project_id
    )
    .fetch_optional(db)
    .await
}

pub fn auto_title_from_prompt(prompt: &str) -> String {
    let collapsed: String = prompt.split_whitespace().collect::<Vec<_>>().join(" ");
    let truncated: String = collapsed.chars().take(MAX_AUTO_TITLE_CHARS).collect();
    truncated
        .trim()
        .chars()
        .take(MAX_DASHBOARD_TITLE_CHARS)
        .collect()
}

pub async fn enqueue_or_start_turn(
    db: &PgPool,
    project_id: Uuid,
    chat_id: Uuid,
    runner_id: Uuid,
    user_id: Uuid,
    prompt: &str,
) -> Result<EnqueueTurnOutcome, sqlx::Error> {
    let mut tx = db.begin().await?;
    let Some(chat) = sqlx::query!(
        "SELECT c.id, c.dashboard_id, d.title
         FROM chats c
         JOIN dashboards d ON d.id = c.dashboard_id
         WHERE c.id = $1 AND c.project_id = $2
         FOR UPDATE OF c",
        chat_id,
        project_id
    )
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(EnqueueTurnOutcome::ChatNotFound);
    };

    let has_running = sqlx::query_scalar!(
        r#"SELECT EXISTS (
             SELECT FROM chat_turns WHERE chat_id = $1 AND status = 'running'
           ) AS "exists!""#,
        chat_id
    )
    .fetch_one(&mut *tx)
    .await?;

    let mut title = chat.title;
    let mut title_updated = false;
    if title.is_empty() {
        let candidate = auto_title_from_prompt(prompt);
        if !candidate.is_empty() {
            sqlx::query!(
                "UPDATE dashboards SET title = $2, updated_at = now() WHERE id = $1",
                chat.dashboard_id,
                candidate
            )
            .execute(&mut *tx)
            .await?;
            title = candidate;
            title_updated = true;
        }
    }

    sqlx::query!(
        "UPDATE chats SET runner_id = $2, updated_at = now() WHERE id = $1",
        chat_id,
        runner_id
    )
    .execute(&mut *tx)
    .await?;

    let max_pos = sqlx::query_scalar!(
        r#"SELECT COALESCE(MAX(position), -1) AS "max_pos!" FROM chat_turns WHERE chat_id = $1"#,
        chat_id
    )
    .fetch_one(&mut *tx)
    .await?;
    let next_pos = max_pos.saturating_add(1);

    let turn_id = Uuid::now_v7();
    if has_running {
        let queued_count = sqlx::query_scalar!(
            r#"SELECT COUNT(*) AS "count!" FROM chat_turns WHERE chat_id = $1 AND status = 'queued'"#,
            chat_id
        )
        .fetch_one(&mut *tx)
        .await?;
        if queued_count >= MAX_QUEUED_TURNS_PER_CHAT {
            return Ok(EnqueueTurnOutcome::TooManyQueued);
        }

        let turn = sqlx::query_as!(
            ChatTurnRow,
            "INSERT INTO chat_turns (id, chat_id, user_id, status, prompt, position)
             VALUES ($1, $2, $3, 'queued', $4, $5)
             RETURNING id, chat_id, user_id, status, prompt, answer_text, ask_prompt,
                       error_code, position, last_seq, created_at, started_at, finished_at",
            turn_id,
            chat_id,
            user_id,
            prompt,
            next_pos
        )
        .fetch_one(&mut *tx)
        .await?;

        tx.commit().await?;
        return Ok(EnqueueTurnOutcome::Queued {
            turn: Box::new(turn),
            title,
            title_updated,
        });
    }

    // Resolve any waiting_user turn when the user replies with a new message.
    let waiting = sqlx::query!(
        "SELECT id, last_seq FROM chat_turns
         WHERE chat_id = $1 AND status = 'waiting_user'
         FOR UPDATE",
        chat_id
    )
    .fetch_optional(&mut *tx)
    .await?;

    let resolved_waiting_turn = if let Some(w) = waiting {
        let event = ChatTurnStreamEvent::Finished {
            status: ChatTurnStatus::Succeeded,
            error_code: None,
        };
        let seq = insert_turn_event(&mut tx, w.id, w.last_seq, &event).await?;
        sqlx::query!(
            "UPDATE chat_turns
             SET status = 'succeeded', last_seq = $2, finished_at = COALESCE(finished_at, now())
             WHERE id = $1",
            w.id,
            seq
        )
        .execute(&mut *tx)
        .await?;
        Some(WaitingResolved {
            turn_id: w.id,
            seq,
            event,
        })
    } else {
        None
    };

    let turn = sqlx::query_as!(
        ChatTurnRow,
        "INSERT INTO chat_turns (id, chat_id, user_id, status, prompt, position, started_at)
         VALUES ($1, $2, $3, 'running', $4, $5, now())
         RETURNING id, chat_id, user_id, status, prompt, answer_text, ask_prompt,
                   error_code, position, last_seq, created_at, started_at, finished_at",
        turn_id,
        chat_id,
        user_id,
        prompt,
        next_pos
    )
    .fetch_one(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(EnqueueTurnOutcome::Started {
        turn: Box::new(turn),
        title,
        title_updated,
        resolved_waiting_turn,
    })
}

pub async fn cancel_or_dequeue_turn(
    db: &PgPool,
    project_id: Uuid,
    chat_id: Uuid,
    turn_id: Uuid,
) -> Result<CancelTurnOutcome, sqlx::Error> {
    let mut tx = db.begin().await?;
    let locked = sqlx::query_scalar!(
        "SELECT id FROM chats WHERE id = $1 AND project_id = $2 FOR UPDATE",
        chat_id,
        project_id
    )
    .fetch_optional(&mut *tx)
    .await?;
    if locked.is_none() {
        return Ok(CancelTurnOutcome::NotFound);
    }

    let Some(turn) = sqlx::query!(
        "SELECT id, status, last_seq FROM chat_turns WHERE id = $1 AND chat_id = $2 FOR UPDATE",
        turn_id,
        chat_id
    )
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(CancelTurnOutcome::NotFound);
    };

    match turn.status.as_str() {
        "queued" => {
            sqlx::query!("DELETE FROM chat_turns WHERE id = $1", turn_id)
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
            Ok(CancelTurnOutcome::Dequeued)
        }
        "running" => Ok(CancelTurnOutcome::Running),
        "waiting_user" => {
            let event = ChatTurnStreamEvent::Finished {
                status: ChatTurnStatus::Cancelled,
                error_code: None,
            };
            let seq = insert_turn_event(&mut tx, turn_id, turn.last_seq, &event).await?;
            sqlx::query!(
                "UPDATE chat_turns
                 SET status = 'cancelled', last_seq = $2, finished_at = now()
                 WHERE id = $1",
                turn_id,
                seq
            )
            .execute(&mut *tx)
            .await?;
            let promoted = promote_next_in_tx(&mut tx, chat_id).await?;
            tx.commit().await?;
            Ok(CancelTurnOutcome::WaitingUserCancelled {
                seq,
                event,
                promoted: promoted.map(Box::new),
            })
        }
        _ => Ok(CancelTurnOutcome::AlreadyFinished),
    }
}

pub async fn retry_turn(
    db: &PgPool,
    project_id: Uuid,
    chat_id: Uuid,
    turn_id: Uuid,
    user_id: Uuid,
    runner_id: Uuid,
) -> Result<RetryTurnOutcome, sqlx::Error> {
    let mut tx = db.begin().await?;
    let locked = sqlx::query_scalar!(
        "SELECT id FROM chats WHERE id = $1 AND project_id = $2 FOR UPDATE",
        chat_id,
        project_id
    )
    .fetch_optional(&mut *tx)
    .await?;
    if locked.is_none() {
        return Ok(RetryTurnOutcome::NotFound);
    }

    let Some(turn) = sqlx::query!(
        "SELECT id, status FROM chat_turns WHERE id = $1 AND chat_id = $2 FOR UPDATE",
        turn_id,
        chat_id
    )
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(RetryTurnOutcome::NotFound);
    };

    if !ChatTurnStatus::from_db(&turn.status).is_retryable() {
        return Ok(RetryTurnOutcome::NotRetryable);
    }

    let has_waiting = sqlx::query_scalar!(
        r#"SELECT EXISTS (
             SELECT FROM chat_turns WHERE chat_id = $1 AND status = 'waiting_user'
           ) AS "exists!""#,
        chat_id
    )
    .fetch_one(&mut *tx)
    .await?;
    if has_waiting {
        return Ok(RetryTurnOutcome::ChatWaitingUser);
    }

    let has_running = sqlx::query_scalar!(
        r#"SELECT EXISTS (
             SELECT FROM chat_turns WHERE chat_id = $1 AND status = 'running'
           ) AS "exists!""#,
        chat_id
    )
    .fetch_one(&mut *tx)
    .await?;

    sqlx::query!("DELETE FROM chat_steps WHERE turn_id = $1", turn_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query!("DELETE FROM chat_results WHERE turn_id = $1", turn_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query!("DELETE FROM chat_turn_events WHERE turn_id = $1", turn_id)
        .execute(&mut *tx)
        .await?;

    sqlx::query!(
        "UPDATE chats SET runner_id = $2, updated_at = now() WHERE id = $1",
        chat_id,
        runner_id
    )
    .execute(&mut *tx)
    .await?;

    let row = if has_running {
        let max_pos = sqlx::query_scalar!(
            r#"SELECT COALESCE(MAX(position), -1) AS "max_pos!" FROM chat_turns WHERE chat_id = $1"#,
            chat_id
        )
        .fetch_one(&mut *tx)
        .await?;
        let next_pos = max_pos.saturating_add(1);
        sqlx::query_as!(
            ChatTurnRow,
            "UPDATE chat_turns
             SET status = 'queued',
                 user_id = $2,
                 answer_text = '',
                 ask_prompt = NULL,
                 error_code = NULL,
                 position = $3,
                 last_seq = 0,
                 started_at = NULL,
                 finished_at = NULL
             WHERE id = $1
             RETURNING id, chat_id, user_id, status, prompt, answer_text, ask_prompt,
                       error_code, position, last_seq, created_at, started_at, finished_at",
            turn_id,
            user_id,
            next_pos
        )
        .fetch_one(&mut *tx)
        .await?
    } else {
        sqlx::query_as!(
            ChatTurnRow,
            "UPDATE chat_turns
             SET status = 'running',
                 user_id = $2,
                 answer_text = '',
                 ask_prompt = NULL,
                 error_code = NULL,
                 last_seq = 0,
                 started_at = now(),
                 finished_at = NULL
             WHERE id = $1
             RETURNING id, chat_id, user_id, status, prompt, answer_text, ask_prompt,
                       error_code, position, last_seq, created_at, started_at, finished_at",
            turn_id,
            user_id
        )
        .fetch_one(&mut *tx)
        .await?
    };

    tx.commit().await?;
    if has_running {
        Ok(RetryTurnOutcome::Queued(Box::new(row)))
    } else {
        Ok(RetryTurnOutcome::Started(Box::new(row)))
    }
}

pub async fn promote_next_queued_turn(
    db: &PgPool,
    chat_id: Uuid,
) -> Result<Option<ChatTurnRow>, sqlx::Error> {
    let mut tx = db.begin().await?;
    let locked = sqlx::query_scalar!("SELECT id FROM chats WHERE id = $1 FOR UPDATE", chat_id)
        .fetch_optional(&mut *tx)
        .await?;
    if locked.is_none() {
        return Ok(None);
    }
    let promoted = promote_next_in_tx(&mut tx, chat_id).await?;
    tx.commit().await?;
    Ok(promoted)
}

async fn promote_next_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    chat_id: Uuid,
) -> Result<Option<ChatTurnRow>, sqlx::Error> {
    let has_blocking = sqlx::query_scalar!(
        r#"SELECT EXISTS (
             SELECT FROM chat_turns
             WHERE chat_id = $1 AND status IN ('running', 'waiting_user')
           ) AS "exists!""#,
        chat_id
    )
    .fetch_one(&mut **tx)
    .await?;
    if has_blocking {
        return Ok(None);
    }

    let next_id = sqlx::query_scalar!(
        "SELECT id FROM chat_turns
         WHERE chat_id = $1 AND status = 'queued'
         ORDER BY position ASC, created_at ASC, id ASC
         LIMIT 1
         FOR UPDATE",
        chat_id
    )
    .fetch_optional(&mut **tx)
    .await?;

    let Some(next_id) = next_id else {
        return Ok(None);
    };

    let row = sqlx::query_as!(
        ChatTurnRow,
        "UPDATE chat_turns
         SET status = 'running',
             started_at = COALESCE(started_at, now())
         WHERE id = $1
         RETURNING id, chat_id, user_id, status, prompt, answer_text, ask_prompt,
                   error_code, position, last_seq, created_at, started_at, finished_at",
        next_id
    )
    .fetch_one(&mut **tx)
    .await?;

    Ok(Some(row))
}

async fn insert_turn_event(
    tx: &mut Transaction<'_, Postgres>,
    turn_id: Uuid,
    current_last_seq: i32,
    event: &ChatTurnStreamEvent,
) -> Result<i32, sqlx::Error> {
    let seq = current_last_seq.saturating_add(1);
    let json_event = serde_json::to_value(event).unwrap_or(Value::Null);
    sqlx::query!(
        "INSERT INTO chat_turn_events (turn_id, seq, event) VALUES ($1, $2, $3)",
        turn_id,
        seq,
        json_event
    )
    .execute(&mut **tx)
    .await?;
    Ok(seq)
}

/// Atomically appends `event` to `chat_turn_events` and folds all state updates onto `chat_turns`,
/// `chat_steps`, and `chat_results` in the same transaction, returning the assigned `seq`.
pub async fn record_event(
    db: &PgPool,
    turn_id: Uuid,
    event: &ChatTurnStreamEvent,
    update: EventUpdate<'_>,
) -> Result<Option<i32>, sqlx::Error> {
    let mut tx = db.begin().await?;
    let Some(current_last_seq) = sqlx::query_scalar!(
        "SELECT last_seq FROM chat_turns WHERE id = $1 FOR UPDATE",
        turn_id
    )
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(None);
    };

    let seq = insert_turn_event(&mut tx, turn_id, current_last_seq, event).await?;

    let ask_prompt_json = update
        .ask_prompt
        .map(|ask| serde_json::to_value(ask).unwrap_or(Value::Null));

    if let Some(status) = update.status {
        sqlx::query!(
            "UPDATE chat_turns
             SET last_seq = $2,
                 answer_text = CASE
                     WHEN $3::text IS NOT NULL THEN $3
                     WHEN $4::text IS NOT NULL THEN answer_text || $4
                     ELSE answer_text
                 END,
                 ask_prompt = COALESCE($5, ask_prompt),
                 status = $6,
                 error_code = $7,
                 started_at = CASE WHEN $8 THEN COALESCE(started_at, now()) ELSE started_at END,
                 finished_at = CASE WHEN $9 THEN COALESCE(finished_at, now()) ELSE finished_at END
             WHERE id = $1",
            turn_id,
            seq,
            update.replace_answer_text,
            update.append_answer_text,
            ask_prompt_json,
            status.status.as_str(),
            status.error_code,
            status.set_started_at,
            status.set_finished_at,
        )
        .execute(&mut *tx)
        .await?;
    } else {
        sqlx::query!(
            "UPDATE chat_turns
             SET last_seq = $2,
                 answer_text = CASE
                     WHEN $3::text IS NOT NULL THEN $3
                     WHEN $4::text IS NOT NULL THEN answer_text || $4
                     ELSE answer_text
                 END,
                 ask_prompt = COALESCE($5, ask_prompt)
             WHERE id = $1",
            turn_id,
            seq,
            update.replace_answer_text,
            update.append_answer_text,
            ask_prompt_json,
        )
        .execute(&mut *tx)
        .await?;
    }

    if let Some(step) = update.step_started {
        sqlx::query!(
            "INSERT INTO chat_steps (id, turn_id, seq, call_id, tool, input, sql, run_id)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
             ON CONFLICT (turn_id, call_id) DO NOTHING",
            step.id,
            turn_id,
            seq,
            step.call_id,
            step.tool,
            step.input,
            step.sql,
            step.run_id
        )
        .execute(&mut *tx)
        .await?;
    }

    if let Some((call_id, ok)) = update.step_finished {
        sqlx::query!(
            "UPDATE chat_steps SET ok = $3 WHERE turn_id = $1 AND call_id = $2",
            turn_id,
            call_id,
            ok
        )
        .execute(&mut *tx)
        .await?;
    }

    if let Some(res) = update.new_result {
        let kind_str = match res.kind {
            ArtifactKind::Table => "table",
            ArtifactKind::Chart => "chart",
        };
        let spec_json = serde_json::to_value(res.spec).unwrap_or(Value::Null);
        let columns_json = serde_json::to_value(res.columns).unwrap_or(Value::Array(Vec::new()));
        sqlx::query!(
            "INSERT INTO chat_results (
                 id, turn_id, kind, title, spec, columns, rows, row_count, truncated
             )
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
            res.id,
            turn_id,
            kind_str,
            res.title,
            spec_json,
            columns_json,
            res.rows,
            res.row_count,
            res.truncated
        )
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;
    Ok(Some(seq))
}

pub async fn list_turn_events(
    db: &PgPool,
    project_id: Uuid,
    chat_id: Uuid,
    turn_id: Uuid,
    after_seq: i32,
) -> Result<Option<(ChatTurnStatus, i32, Vec<SequencedTurnEvent>)>, sqlx::Error> {
    let Some(turn) = sqlx::query!(
        "SELECT t.status, t.last_seq
         FROM chat_turns t
         JOIN chats c ON c.id = t.chat_id
         WHERE t.id = $1 AND t.chat_id = $2 AND c.project_id = $3",
        turn_id,
        chat_id,
        project_id
    )
    .fetch_optional(db)
    .await?
    else {
        return Ok(None);
    };

    let rows = sqlx::query!(
        "SELECT seq, event
         FROM chat_turn_events
         WHERE turn_id = $1 AND seq > $2
         ORDER BY seq ASC",
        turn_id,
        after_seq
    )
    .fetch_all(db)
    .await?;

    let mut events = Vec::with_capacity(rows.len());
    for row in rows {
        if let Ok(event) = serde_json::from_value::<ChatTurnStreamEvent>(row.event) {
            events.push(SequencedTurnEvent {
                seq: row.seq,
                event,
            });
        }
    }

    Ok(Some((
        ChatTurnStatus::from_db(&turn.status),
        turn.last_seq,
        events,
    )))
}

pub async fn delete_chat(
    db: &PgPool,
    project_id: Uuid,
    chat_id: Uuid,
) -> Result<Option<(Uuid, Option<Uuid>)>, sqlx::Error> {
    let mut tx = db.begin().await?;
    let Some(chat) = sqlx::query!(
        "SELECT c.dashboard_id, c.runner_id, p.runner_id AS project_runner_id
         FROM chats c
         JOIN projects p ON p.id = c.project_id
         WHERE c.id = $1 AND c.project_id = $2
         FOR UPDATE OF c",
        chat_id,
        project_id
    )
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(None);
    };

    let target_runner_id = chat.runner_id.or(chat.project_runner_id);
    let deletion_id = Uuid::now_v7();
    if let Some(runner_id) = target_runner_id {
        sqlx::query!(
            "INSERT INTO pending_chat_deletions (id, runner_id, chat_id)
             VALUES ($1, $2, $3)",
            deletion_id,
            runner_id,
            chat_id
        )
        .execute(&mut *tx)
        .await?;
    }

    // Deleting the 1:1 dashboard cascades to `chats`, `chat_turns`, `chat_steps`, `chat_results`,
    // and `chat_turn_events`.
    sqlx::query!(
        "DELETE FROM dashboards WHERE id = $1 AND project_id = $2",
        chat.dashboard_id,
        project_id
    )
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(Some((deletion_id, target_runner_id)))
}

pub async fn list_pending_deletions(
    db: &PgPool,
    runner_id: Uuid,
) -> Result<Vec<PendingChatDeletionRow>, sqlx::Error> {
    sqlx::query_as!(
        PendingChatDeletionRow,
        "SELECT id, runner_id, chat_id
         FROM pending_chat_deletions
         WHERE runner_id = $1
         ORDER BY created_at ASC",
        runner_id
    )
    .fetch_all(db)
    .await
}

pub async fn remove_pending_deletion(db: &PgPool, deletion_id: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "DELETE FROM pending_chat_deletions WHERE id = $1",
        deletion_id
    )
    .execute(db)
    .await?;
    Ok(())
}

pub async fn load_turn_sources(
    db: &PgPool,
    project_id: Uuid,
) -> Result<Vec<TurnSource>, sqlx::Error> {
    let rows = sqlx::query!(
        "SELECT id, name, kind FROM sources WHERE project_id = $1 ORDER BY created_at ASC, id ASC",
        project_id
    )
    .fetch_all(db)
    .await?;

    Ok(rows
        .into_iter()
        .map(|row| {
            let dialect = match row.kind.as_str() {
                "postgres" => Some("postgresql".to_owned()),
                "mysql" => Some("mysql".to_owned()),
                "sqlite" => Some("sqlite".to_owned()),
                "file" => Some("duckdb".to_owned()),
                _ => None,
            };
            TurnSource {
                id: row.id,
                name: row.name,
                kind: row.kind,
                dialect,
            }
        })
        .collect())
}

pub async fn load_user_language(db: &PgPool, user_id: Uuid) -> Result<Option<String>, sqlx::Error> {
    let lang = sqlx::query_scalar!("SELECT language FROM users WHERE id = $1", user_id)
        .fetch_optional(db)
        .await?
        .flatten();
    Ok(lang)
}

pub async fn load_prior_summary(
    db: &PgPool,
    chat_id: Uuid,
    exclude_turn_id: Uuid,
) -> Result<Option<String>, sqlx::Error> {
    let mut rows = sqlx::query!(
        "SELECT prompt, answer_text, ask_prompt
         FROM chat_turns
         WHERE chat_id = $1
           AND id <> $2
           AND status IN ('succeeded', 'waiting_user', 'failed', 'cancelled')
         ORDER BY position DESC, created_at DESC, id DESC
         LIMIT 10",
        chat_id,
        exclude_turn_id
    )
    .fetch_all(db)
    .await?;

    if rows.is_empty() {
        return Ok(None);
    }
    rows.reverse();

    let mut summary = String::new();
    for row in rows {
        let prompt: String = row.prompt.chars().take(400).collect();
        let answer: String = row.answer_text.chars().take(800).collect();
        summary.push_str("User: ");
        summary.push_str(&prompt);
        summary.push('\n');
        if !answer.trim().is_empty() {
            summary.push_str("Assistant: ");
            summary.push_str(&answer);
            summary.push('\n');
        }
        if let Some(ask_val) = row.ask_prompt
            && let Ok(ask) = serde_json::from_value::<AskPromptDto>(ask_val)
        {
            let q: String = ask.question.chars().take(200).collect();
            summary.push_str("Assistant asked user: ");
            summary.push_str(&q);
            summary.push('\n');
        }
        if summary.chars().count() >= 3_800 {
            break;
        }
    }
    let summary: String = summary.chars().take(3_800).collect();
    if summary.trim().is_empty() {
        Ok(None)
    } else {
        Ok(Some(summary))
    }
}

pub async fn query_run_was_cut(
    db: &PgPool,
    project_id: Uuid,
    run_id: Uuid,
) -> Result<bool, sqlx::Error> {
    let cut = sqlx::query_scalar!(
        "SELECT cut FROM query_runs WHERE id = $1 AND project_id = $2",
        run_id,
        project_id
    )
    .fetch_optional(db)
    .await?
    .flatten();
    Ok(cut.is_some())
}

/// Marks any queued or running turns left open from a previous server process as failed with
/// `server_restarted`. Turns in `waiting_user` survive server restarts.
pub async fn fail_interrupted_turns(db: &PgPool) -> Result<(), sqlx::Error> {
    let mut tx = db.begin().await?;
    let interrupted = sqlx::query!(
        "SELECT id, last_seq
         FROM chat_turns
         WHERE status IN ('queued', 'running')
         FOR UPDATE"
    )
    .fetch_all(&mut *tx)
    .await?;

    let event = ChatTurnStreamEvent::Finished {
        status: ChatTurnStatus::Failed,
        error_code: Some("server_restarted".to_owned()),
    };

    for row in interrupted {
        let seq = insert_turn_event(&mut tx, row.id, row.last_seq, &event).await?;
        sqlx::query!(
            "UPDATE chat_turns
             SET status = 'failed',
                 error_code = 'server_restarted',
                 last_seq = $2,
                 finished_at = now()
             WHERE id = $1",
            row.id,
            seq
        )
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;
    Ok(())
}
