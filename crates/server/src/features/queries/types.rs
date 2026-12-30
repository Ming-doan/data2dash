use std::fmt;

use data2dash_protocol::queries::{CutReason, EndState, ParameterInfo, RunError};
use serde::{Deserialize, Serialize};
use time::{Duration, OffsetDateTime};
use utoipa::ToSchema;
use uuid::Uuid;

use super::queries::QueryRunRow;
use crate::features::sources::ErrorPositionDto;

/// Must match `DEFAULT_RESULT_TTL` in the runner (`crates/runner/src/queries/store.rs`).
const RESULT_TTL: Duration = Duration::seconds(3600);
pub(super) const MAX_ERROR_MESSAGE_CHARS: usize = 2000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum QueryRunState {
    Waiting,
    Running,
    Succeeded,
    Failed,
    Cancelled,
}

impl QueryRunState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Waiting => "waiting",
            Self::Running => "running",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn from_db(raw: &str) -> Self {
        match raw {
            "waiting" => Self::Waiting,
            "running" => Self::Running,
            "succeeded" => Self::Succeeded,
            "cancelled" => Self::Cancelled,
            _ => Self::Failed,
        }
    }

    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Succeeded | Self::Failed | Self::Cancelled)
    }
}

impl From<EndState> for QueryRunState {
    fn from(value: EndState) -> Self {
        match value {
            EndState::Succeeded => Self::Succeeded,
            EndState::Failed => Self::Failed,
            EndState::Cancelled => Self::Cancelled,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum CutReasonDto {
    Rows,
    Bytes,
}

impl CutReasonDto {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Rows => "rows",
            Self::Bytes => "bytes",
        }
    }

    pub fn from_db(raw: &str) -> Option<Self> {
        match raw {
            "rows" => Some(Self::Rows),
            "bytes" => Some(Self::Bytes),
            _ => None,
        }
    }
}

impl From<CutReason> for CutReasonDto {
    fn from(value: CutReason) -> Self {
        match value {
            CutReason::Rows => Self::Rows,
            CutReason::Bytes => Self::Bytes,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ParameterInfoDto {
    pub name: String,
    pub kind: String,
}

impl From<ParameterInfo> for ParameterInfoDto {
    fn from(value: ParameterInfo) -> Self {
        Self {
            name: value.name,
            kind: value.kind,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, ToSchema)]
pub struct RunStarter {
    pub id: Uuid,
    #[schema(required)]
    pub name: Option<String>,
}

#[derive(Clone, Serialize, ToSchema)]
pub struct QueryRunError {
    pub code: String,
    pub message: String,
    #[schema(required)]
    pub position: Option<ErrorPositionDto>,
}

impl fmt::Debug for QueryRunError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("QueryRunError")
            .field("code", &self.code)
            .field("message", &"[REDACTED]")
            .field("position", &self.position)
            .finish()
    }
}

impl From<RunError> for QueryRunError {
    fn from(value: RunError) -> Self {
        Self {
            code: value.code,
            message: truncate_chars(&value.message, MAX_ERROR_MESSAGE_CHARS),
            position: value.position.map(Into::into),
        }
    }
}

#[derive(Clone, Serialize, ToSchema)]
pub struct QueryRun {
    pub id: Uuid,
    #[schema(required)]
    pub source_id: Option<Uuid>,
    #[schema(required)]
    pub started_by: Option<RunStarter>,
    pub sql: String,
    pub parameters: Vec<ParameterInfoDto>,
    pub state: QueryRunState,
    #[schema(required)]
    pub position: Option<u32>,
    pub rows_ready: u64,
    pub row_count: u64,
    pub byte_count: u64,
    #[schema(required)]
    pub cut: Option<CutReasonDto>,
    #[schema(required)]
    pub error: Option<QueryRunError>,
    #[schema(required)]
    pub elapsed_ms: Option<u64>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    #[schema(required)]
    pub started_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    #[schema(required)]
    pub finished_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    #[schema(required)]
    pub rows_expire_at: Option<OffsetDateTime>,
}

impl fmt::Debug for QueryRun {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("QueryRun")
            .field("id", &self.id)
            .field("source_id", &self.source_id)
            .field("state", &self.state)
            .field("row_count", &self.row_count)
            .field("byte_count", &self.byte_count)
            .field("sql", &"[REDACTED]")
            .finish()
    }
}

impl QueryRun {
    pub fn from_row(row: QueryRunRow, position: Option<u32>, live_rows_ready: Option<u64>) -> Self {
        let state = QueryRunState::from_db(&row.state);
        let parameters: Vec<ParameterInfoDto> =
            serde_json::from_value(row.parameters).unwrap_or_default();
        let row_count = u64::try_from(row.row_count).unwrap_or(0);
        let byte_count = u64::try_from(row.byte_count).unwrap_or(0);
        let rows_ready = if state.is_terminal() {
            row_count
        } else {
            live_rows_ready.unwrap_or(row_count)
        };
        let position = if state == QueryRunState::Waiting {
            position
        } else {
            None
        };
        let error = row.error_code.map(|code| {
            let position = match (
                row.error_line.and_then(|v| u32::try_from(v).ok()),
                row.error_column.and_then(|v| u32::try_from(v).ok()),
            ) {
                (Some(line), Some(column)) => Some(ErrorPositionDto { line, column }),
                _ => None,
            };
            QueryRunError {
                code,
                message: row.error_message.unwrap_or_default(),
                position,
            }
        });
        let rows_expire_at = if state == QueryRunState::Succeeded {
            row.finished_at.map(|t| t + RESULT_TTL)
        } else {
            None
        };

        Self {
            id: row.id,
            source_id: row.source_id,
            started_by: row.started_by.map(|id| RunStarter {
                id,
                name: row.started_by_name,
            }),
            sql: row.sql,
            parameters,
            state,
            position,
            rows_ready,
            row_count,
            byte_count,
            cut: row.cut.as_deref().and_then(CutReasonDto::from_db),
            error,
            elapsed_ms: row.elapsed_ms.and_then(|v| u64::try_from(v).ok()),
            created_at: row.created_at,
            started_at: row.started_at,
            finished_at: row.finished_at,
            rows_expire_at,
        }
    }
}

pub(super) fn truncate_chars(text: &str, max_chars: usize) -> String {
    match text.char_indices().nth(max_chars) {
        Some((idx, _)) => text[..idx].to_owned(),
        None => text.to_owned(),
    }
}
