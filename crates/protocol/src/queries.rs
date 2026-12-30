//! Query execution, cancellation, and row-page streaming messages shared by the server and
//! the runner.

use std::{collections::BTreeMap, fmt};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::{
    request::{Never, Request},
    sources::{CanonicalType, ErrorPosition},
};

/// Maximum serialized `QueryPlan` payload sent as request input data (2 MiB).
pub const MAX_QUERY_PLAN_BYTES: usize = 2 * 1024 * 1024;
/// Maximum SQL text length accepted for a query run (64 KiB).
pub const MAX_QUERY_SQL_BYTES: usize = 65_536;
/// Default query execution timeout in seconds.
pub const DEFAULT_QUERY_TIMEOUT_SECS: u32 = 30;
/// Minimum allowed query execution timeout in seconds.
pub const MIN_QUERY_TIMEOUT_SECS: u32 = 1;
/// Maximum allowed query execution timeout in seconds.
pub const MAX_QUERY_TIMEOUT_SECS: u32 = 300;
/// Default maximum rows per query result.
pub const DEFAULT_QUERY_MAX_ROWS: u32 = 10_000;
/// Default maximum NDJSON bytes per query result (10 MiB).
pub const DEFAULT_QUERY_MAX_BYTES: u64 = 10 * 1024 * 1024;
/// Maximum number of parameters accepted in one query run.
pub const MAX_PARAM_COUNT: usize = 100;
/// Maximum byte length of a single parameter name.
pub const MAX_PARAM_NAME_BYTES: usize = 63;
/// Maximum total byte size of all parameter values in one query run (1 MiB).
pub const MAX_PARAM_VALUE_BYTES: usize = 1024 * 1024;
/// Default number of rows per result page.
pub const DEFAULT_PAGE_ROWS: u32 = 100;
/// Maximum number of rows per result page.
pub const MAX_PAGE_ROWS: u32 = 500;
/// Soft byte cap for a result page (1 MiB); at least one row is always returned.
pub const MAX_PAGE_BYTES: usize = 1024 * 1024;

/// Starts a query run on the runner.
///
/// The [`QueryPlan`] travels on the request's binary input stream (up to
/// [`MAX_QUERY_PLAN_BYTES`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunQuery {
    pub run_id: Uuid,
    pub project_id: Uuid,
    pub owner: RunOwner,
    pub timeout_secs: u32,
    pub max_rows: u32,
    pub max_bytes: u64,
}

impl Request for RunQuery {
    const KIND: &'static str = "queries.run";
    type Event = RunEvent;
    type Answer = RunEnd;

    fn idempotency_key(&self) -> Option<Uuid> {
        Some(self.run_id)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RunOwner {
    User { id: Uuid },
    System,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum QueryPlan {
    Source {
        source_id: Uuid,
        kind: String,
        config: Value,
        sql: String,
        #[serde(default)]
        params: RunParams,
    },
}

impl fmt::Debug for QueryPlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Source {
                source_id,
                kind,
                params,
                ..
            } => f
                .debug_struct("QueryPlan::Source")
                .field("source_id", source_id)
                .field("kind", kind)
                .field("config", &"[REDACTED]")
                .field("sql", &"[REDACTED]")
                .field("params", params)
                .finish(),
        }
    }
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunParams {
    #[serde(default)]
    pub values: BTreeMap<String, ParamValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub date_range: Option<DateRange>,
}

impl fmt::Debug for RunParams {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RunParams")
            .field("names", &self.values.keys().collect::<Vec<_>>())
            .field(
                "date_range",
                &self.date_range.as_ref().map(|_| "[REDACTED]"),
            )
            .finish()
    }
}

/// Inclusive calendar date range; the runner exposes `:date_from` and `:date_before` (the day
/// after `to`).
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DateRange {
    #[serde(with = "iso_date")]
    pub from: time::Date,
    #[serde(with = "iso_date")]
    pub to: time::Date,
}

pub(crate) mod iso_date {
    use serde::{Deserialize, Deserializer, Serializer, de};
    use time::Date;
    use time::macros::format_description;

    const FMT: &[time::format_description::FormatItem<'static>] =
        format_description!("[year]-[month]-[day]");

    pub fn serialize<S: Serializer>(date: &Date, serializer: S) -> Result<S::Ok, S::Error> {
        let formatted = date.format(FMT).map_err(serde::ser::Error::custom)?;
        serializer.serialize_str(&formatted)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Date, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Date::parse(&raw, FMT).map_err(de::Error::custom)
    }
}

impl fmt::Debug for DateRange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("DateRange([REDACTED])")
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "snake_case")]
pub enum ParamValue {
    Null,
    Text(String),
    Integer(String),
    Decimal(String),
    Boolean(bool),
    Date(String),
    Timestamp(String),
}

impl fmt::Debug for ParamValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let kind = match self {
            Self::Null => "Null",
            Self::Text(_) => "Text",
            Self::Integer(_) => "Integer",
            Self::Decimal(_) => "Decimal",
            Self::Boolean(_) => "Boolean",
            Self::Date(_) => "Date",
            Self::Timestamp(_) => "Timestamp",
        };
        write!(f, "ParamValue::{kind}([REDACTED])")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RunEvent {
    Waiting { position: u32 },
    Running,
    Rows { ready: u64 },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunEnd {
    pub state: EndState,
    pub rows: u64,
    pub bytes: u64,
    pub elapsed_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cut: Option<CutReason>,
    #[serde(default)]
    pub parameters: Vec<ParameterInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<RunError>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EndState {
    Succeeded,
    Failed,
    Cancelled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CutReason {
    Rows,
    Bytes,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParameterInfo {
    pub name: String,
    pub kind: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunError {
    pub code: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<ErrorPosition>,
}

/// Cancels a waiting or running query on the runner.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CancelQuery {
    pub project_id: Uuid,
    pub run_id: Uuid,
}

impl Request for CancelQuery {
    const KIND: &'static str = "queries.cancel";
    type Event = Never;
    type Answer = CancelAnswer;

    fn idempotency_key(&self) -> Option<Uuid> {
        None
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CancelAnswer {
    pub found: bool,
}

/// Reads one page of rows from a running or finished query result file.
///
/// The runner streams line 1 ([`ResultHeader`]) followed by row NDJSON lines on the request's
/// binary output stream.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadRows {
    pub project_id: Uuid,
    pub run_id: Uuid,
    pub offset: u64,
    pub limit: u32,
}

impl Request for ReadRows {
    const KIND: &'static str = "queries.read";
    type Event = Never;
    type Answer = RowsPage;

    fn idempotency_key(&self) -> Option<Uuid> {
        None
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RowsPage {
    pub count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_offset: Option<u64>,
    pub ready: u64,
    pub complete: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResultHeader {
    pub columns: Vec<QueryColumn>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueryColumn {
    pub name: String,
    pub data_type: String,
    pub canonical_type: CanonicalType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub precision: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<i32>,
}
