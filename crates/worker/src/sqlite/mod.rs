//! Sandboxed, read-only SQLite execution inside `data2dash-worker`.

mod discover;
mod open;
mod paging;
mod query;
mod types;

use std::time::Duration;

use data2dash_protocol::worker::{Reply, SqliteError, SqliteErrorKind};

pub use discover::{discover, test_connection};
pub use query::{stream_page, stream_query};

pub(crate) type SqliteResult<T> = Result<T, SqliteError>;

pub(crate) fn reply_or_error<T>(result: SqliteResult<T>, ok: impl FnOnce(T) -> Reply) -> Reply {
    match result {
        Ok(value) => ok(value),
        Err(error) => Reply::SqliteError(error),
    }
}

pub(crate) fn clamped_timeout(timeout_ms: u64) -> Duration {
    Duration::from_millis(timeout_ms.clamp(1, 300_000))
}

pub(crate) fn sqlite_error(kind: SqliteErrorKind, message: impl Into<String>) -> SqliteError {
    SqliteError {
        kind,
        message: message.into(),
        position: None,
    }
}

pub(crate) fn sqlite_error_at(
    kind: SqliteErrorKind,
    message: impl Into<String>,
    position: Option<data2dash_protocol::sources::ErrorPosition>,
) -> SqliteError {
    SqliteError {
        kind,
        message: message.into(),
        position,
    }
}
