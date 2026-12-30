use std::fmt;

use data2dash_protocol::agent_tools::{ArtifactKind, ChartSpec};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use time::OffsetDateTime;
use utoipa::ToSchema;
use uuid::Uuid;

use super::queries::{ChatResultRow, ChatRow, ChatStepRow, ChatTurnRow};
use crate::features::queries::QueryColumnDto;

pub const MAX_CHAT_PROMPT_BYTES: usize = 65_536;
pub const MAX_DASHBOARD_TITLE_CHARS: usize = 200;
pub const MAX_AUTO_TITLE_CHARS: usize = 80;
pub const MAX_CHAT_RESULT_ROWS: usize = 1_000;
pub const MAX_CHAT_RESULT_BYTES: usize = 1_048_576;
pub const MAX_QUEUED_TURNS_PER_CHAT: i64 = 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ChatTurnStatus {
    Queued,
    Running,
    WaitingUser,
    Succeeded,
    Failed,
    Cancelled,
}

impl ChatTurnStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::WaitingUser => "waiting_user",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn from_db(raw: &str) -> Self {
        match raw {
            "queued" => Self::Queued,
            "running" => Self::Running,
            "waiting_user" => Self::WaitingUser,
            "succeeded" => Self::Succeeded,
            "cancelled" => Self::Cancelled,
            _ => Self::Failed,
        }
    }

    pub const fn is_retryable(self) -> bool {
        matches!(self, Self::Failed | Self::Cancelled)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct AskPromptDto {
    pub question: String,
    #[serde(default)]
    pub options: Vec<String>,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct ChatSummary {
    pub id: Uuid,
    pub project_id: Uuid,
    pub dashboard_id: Uuid,
    pub title: String,
    #[schema(required)]
    pub created_by: Option<Uuid>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}

impl From<ChatRow> for ChatSummary {
    fn from(row: ChatRow) -> Self {
        Self {
            id: row.id,
            project_id: row.project_id,
            dashboard_id: row.dashboard_id,
            title: row.title,
            created_by: row.created_by,
            created_at: row.created_at,
            updated_at: row.updated_at,
        }
    }
}

#[derive(Clone, Serialize, ToSchema)]
pub struct ChatStepDto {
    pub id: Uuid,
    pub turn_id: Uuid,
    pub seq: i32,
    pub call_id: String,
    pub tool: String,
    #[schema(required)]
    pub input: Option<Value>,
    #[schema(required)]
    pub ok: Option<bool>,
    #[schema(required)]
    pub sql: Option<String>,
    #[schema(required)]
    pub run_id: Option<Uuid>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

impl fmt::Debug for ChatStepDto {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ChatStepDto")
            .field("id", &self.id)
            .field("turn_id", &self.turn_id)
            .field("seq", &self.seq)
            .field("call_id", &self.call_id)
            .field("tool", &self.tool)
            .field("ok", &self.ok)
            .field("run_id", &self.run_id)
            .finish()
    }
}

impl From<ChatStepRow> for ChatStepDto {
    fn from(row: ChatStepRow) -> Self {
        Self {
            id: row.id,
            turn_id: row.turn_id,
            seq: row.seq,
            call_id: row.call_id,
            tool: row.tool,
            input: row.input,
            ok: row.ok,
            sql: row.sql,
            run_id: row.run_id,
            created_at: row.created_at,
        }
    }
}

#[derive(Clone, Serialize, ToSchema)]
pub struct ChatResultDto {
    pub id: Uuid,
    pub turn_id: Uuid,
    pub kind: ArtifactKind,
    pub title: String,
    pub spec: ChartSpec,
    pub columns: Vec<QueryColumnDto>,
    #[schema(value_type = Vec<Vec<serde_json::Value>>)]
    pub rows: Vec<Value>,
    pub row_count: i32,
    pub truncated: bool,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

impl fmt::Debug for ChatResultDto {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ChatResultDto")
            .field("id", &self.id)
            .field("turn_id", &self.turn_id)
            .field("kind", &self.kind)
            .field("row_count", &self.row_count)
            .field("truncated", &self.truncated)
            .finish()
    }
}

impl From<ChatResultRow> for ChatResultDto {
    fn from(row: ChatResultRow) -> Self {
        let kind = match row.kind.as_str() {
            "chart" => ArtifactKind::Chart,
            _ => ArtifactKind::Table,
        };
        let spec: ChartSpec = serde_json::from_value(row.spec).unwrap_or(ChartSpec {
            kind: data2dash_protocol::agent_tools::ChartKind::Table,
            title: Some(row.title.clone()),
            columns: Vec::new(),
            x: None,
            y: Vec::new(),
            series: None,
            value: None,
            x_label: None,
            y_label: None,
            stacked: None,
            format: None,
        });
        let columns: Vec<QueryColumnDto> = serde_json::from_value(row.columns).unwrap_or_default();
        let rows: Vec<Value> = serde_json::from_value(row.rows).unwrap_or_default();
        Self {
            id: row.id,
            turn_id: row.turn_id,
            kind,
            title: row.title,
            spec,
            columns,
            rows,
            row_count: row.row_count,
            truncated: row.truncated,
            created_at: row.created_at,
        }
    }
}

#[derive(Clone, Serialize, ToSchema)]
pub struct ChatTurnDto {
    pub id: Uuid,
    pub chat_id: Uuid,
    #[schema(required)]
    pub user_id: Option<Uuid>,
    pub status: ChatTurnStatus,
    pub prompt: String,
    pub answer_text: String,
    #[schema(required)]
    pub ask_prompt: Option<AskPromptDto>,
    #[schema(required)]
    pub error_code: Option<String>,
    pub position: i32,
    pub last_seq: i32,
    pub steps: Vec<ChatStepDto>,
    pub results: Vec<ChatResultDto>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    #[schema(required)]
    pub started_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    #[schema(required)]
    pub finished_at: Option<OffsetDateTime>,
}

impl fmt::Debug for ChatTurnDto {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ChatTurnDto")
            .field("id", &self.id)
            .field("chat_id", &self.chat_id)
            .field("status", &self.status)
            .field("position", &self.position)
            .field("last_seq", &self.last_seq)
            .field("error_code", &self.error_code)
            .finish()
    }
}

impl ChatTurnDto {
    pub fn from_row(
        row: ChatTurnRow,
        steps: Vec<ChatStepDto>,
        results: Vec<ChatResultDto>,
    ) -> Self {
        let ask_prompt = row
            .ask_prompt
            .and_then(|value| serde_json::from_value::<AskPromptDto>(value).ok());
        Self {
            id: row.id,
            chat_id: row.chat_id,
            user_id: row.user_id,
            status: ChatTurnStatus::from_db(&row.status),
            prompt: row.prompt,
            answer_text: row.answer_text,
            ask_prompt,
            error_code: row.error_code,
            position: row.position,
            last_seq: row.last_seq,
            steps,
            results,
            created_at: row.created_at,
            started_at: row.started_at,
            finished_at: row.finished_at,
        }
    }
}

#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct ChatDetail {
    pub chat: ChatSummary,
    pub turns: Vec<ChatTurnDto>,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct SendMessageResponse {
    pub chat_id: Uuid,
    pub title: String,
    pub turn: ChatTurnDto,
}

#[derive(Default, Deserialize, ToSchema)]
pub struct CreateChat {
    #[serde(default)]
    pub title: Option<String>,
}

impl fmt::Debug for CreateChat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CreateChat")
            .field("has_title", &self.title.is_some())
            .finish()
    }
}

#[derive(Deserialize, ToSchema)]
pub struct SendMessage {
    pub text: String,
}

impl fmt::Debug for SendMessage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SendMessage")
            .field("len", &self.text.len())
            .finish()
    }
}

#[derive(Default, Deserialize)]
pub struct ListEventsQuery {
    pub after_seq: Option<i32>,
}

/// Sequenced stream events stored in `chat_turn_events` and sent on `/ws/app`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ChatTurnStreamEvent {
    Running,
    Waiting,
    Started {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
    },
    Text {
        block: u32,
        text: String,
    },
    TextRemoved {
        block: u32,
    },
    ToolStarted {
        call_id: String,
        tool: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        input: Option<Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sql: Option<String>,
    },
    ToolFinished {
        call_id: String,
        ok: bool,
    },
    Retrying {
        after_ms: u64,
    },
    Artifact {
        result_id: Uuid,
        kind: ArtifactKind,
        run_id: Uuid,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        saved_query_id: Option<Uuid>,
        title: String,
        spec: Box<ChartSpec>,
        columns: Vec<QueryColumnDto>,
        row_count: i32,
        truncated: bool,
    },
    AskUser {
        question: String,
        #[serde(default)]
        options: Vec<String>,
    },
    TitleUpdated {
        title: String,
    },
    Finished {
        status: ChatTurnStatus,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error_code: Option<String>,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct SequencedTurnEvent {
    pub seq: i32,
    pub event: ChatTurnStreamEvent,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct TurnEventsPage {
    pub turn_id: Uuid,
    pub status: ChatTurnStatus,
    pub last_seq: i32,
    pub events: Vec<SequencedTurnEvent>,
}

#[derive(Serialize)]
#[serde(tag = "type", rename = "chat_turn_event")]
pub struct ChatTurnLiveEvent {
    pub project_id: Uuid,
    pub chat_id: Uuid,
    pub turn_id: Uuid,
    pub seq: i32,
    pub event: ChatTurnStreamEvent,
}
