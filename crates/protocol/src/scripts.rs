//! Script execution request, log events, result metadata, and error types shared by the
//! server and the runner.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::{
    request::Request,
    sources::{CanonicalType, ErrorPosition},
};

/// Default wall-clock limit for a single script execution.
pub const DEFAULT_SCRIPT_WALL_TIME_SECS: u64 = 60;
/// Default memory ceiling (256 MiB) for a single script execution.
pub const DEFAULT_SCRIPT_MEMORY_BYTES: u64 = 256 * 1024 * 1024;
/// Maximum number of outbound HTTPS requests (including redirect hops) per script run.
pub const DEFAULT_MAX_FETCH_REQUESTS: u32 = 20;
/// Maximum number of redirects followed for a single `ctx.fetch` call.
pub const DEFAULT_MAX_REDIRECTS: u32 = 5;
/// Maximum response body size (10 MiB) per `ctx.fetch` request.
pub const DEFAULT_MAX_FETCH_RESPONSE_BYTES: usize = 10 * 1024 * 1024;
/// Maximum request body size (1 MiB) per `ctx.fetch` request.
pub const DEFAULT_MAX_FETCH_REQUEST_BYTES: usize = 1024 * 1024;
/// Maximum number of rows returned by one script execution.
pub const DEFAULT_MAX_RESULT_ROWS: usize = 10_000;
/// Maximum serialized NDJSON result size (10 MiB) returned by one script execution.
pub const DEFAULT_MAX_RESULT_BYTES: usize = 10 * 1024 * 1024;
/// Maximum number of log entries emitted per script run.
pub const DEFAULT_MAX_LOG_ENTRIES: usize = 500;
/// Maximum UTF-8 byte length of a single log entry message.
pub const DEFAULT_MAX_LOG_ENTRY_BYTES: usize = 4 * 1024;
/// Maximum total log bytes emitted per script run.
pub const DEFAULT_MAX_LOG_BYTES: usize = 256 * 1024;
/// Maximum accepted script source length in bytes.
pub const MAX_SCRIPT_CODE_BYTES: usize = 256 * 1024;

/// Runs a JavaScript or TypeScript script inside the runner's Deno sandbox.
///
/// Returned rows are streamed as NDJSON chunks on the request's binary stream before
/// [`RunScriptAnswer`] is sent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunScript {
    pub project_id: Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script_id: Option<Uuid>,
    pub code: String,
    #[serde(default)]
    pub params: serde_json::Map<String, Value>,
    #[serde(default)]
    pub approved_hosts: Vec<String>,
}

impl Request for RunScript {
    const KIND: &'static str = "scripts.run";
    type Event = ScriptEvent;
    type Answer = RunScriptAnswer;

    fn idempotency_key(&self) -> Option<Uuid> {
        None
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScriptLogLevel {
    Debug,
    Info,
    Warn,
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScriptLogEntry {
    pub level: ScriptLogLevel,
    pub message: String,
    pub timestamp_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ScriptEvent {
    Log(ScriptLogEntry),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScriptColumn {
    pub name: String,
    pub canonical_type: CanonicalType,
    pub nullable: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunScriptAnswer {
    pub columns: Vec<ScriptColumn>,
    pub row_count: u64,
    pub result_bytes: u64,
    pub truncated: bool,
    pub duration_ms: u64,
    pub fetch_count: u32,
    pub query_count: u32,
    #[serde(default)]
    pub logs_truncated: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScriptErrorCode {
    SyntaxError,
    RuntimeError,
    InvalidReturn,
    PermissionDenied,
    HostNotApproved,
    BlockedAddress,
    InvalidUrl,
    RedirectBlocked,
    TooManyRequests,
    ResponseTooLarge,
    FetchFailed,
    QueryFailed,
    Timeout,
    MemoryLimit,
    Cancelled,
    Busy,
    Internal,
}

impl ScriptErrorCode {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SyntaxError => "syntax_error",
            Self::RuntimeError => "runtime_error",
            Self::InvalidReturn => "invalid_return",
            Self::PermissionDenied => "permission_denied",
            Self::HostNotApproved => "host_not_approved",
            Self::BlockedAddress => "blocked_address",
            Self::InvalidUrl => "invalid_url",
            Self::RedirectBlocked => "redirect_blocked",
            Self::TooManyRequests => "too_many_requests",
            Self::ResponseTooLarge => "response_too_large",
            Self::FetchFailed => "fetch_failed",
            Self::QueryFailed => "query_failed",
            Self::Timeout => "timeout",
            Self::MemoryLimit => "memory_limit",
            Self::Cancelled => "cancelled",
            Self::Busy => "busy",
            Self::Internal => "internal",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScriptErrorDetail {
    pub code: ScriptErrorCode,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<ErrorPosition>,
}
