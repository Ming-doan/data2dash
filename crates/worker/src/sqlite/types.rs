//! SQLite type mapping, identifier quoting, cell encoding, and safe error mapping.

use data2dash_protocol::{
    sources::CanonicalType,
    worker::{Param, SqliteCell, SqliteError, SqliteErrorKind},
};
use rusqlite::{ErrorCode, types::Value, types::ValueRef};

use super::sqlite_error;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorStage {
    Open,
    Prepare,
    Step,
}

#[must_use]
pub fn quote_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

#[must_use]
pub fn format_declared_type(declared: Option<&str>) -> String {
    let trimmed = declared.unwrap_or("").trim();
    if trimmed.is_empty() {
        "ANY".to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// Maps SQLite declared column types (and SQLite type affinity rules) to [`CanonicalType`].
#[must_use]
pub fn canonical_type(declared: Option<&str>) -> CanonicalType {
    let raw = declared.unwrap_or("").trim();
    if raw.is_empty() {
        return CanonicalType::Unknown;
    }
    let upper = raw.to_ascii_uppercase();
    let base = upper.split('(').next().unwrap_or("").trim();

    if base == "ANY" {
        return CanonicalType::Unknown;
    }
    if base.contains("BOOL") {
        return CanonicalType::Boolean;
    }
    if base == "UUID" {
        return CanonicalType::Uuid;
    }
    if base == "JSON" || base == "JSONB" {
        return CanonicalType::Json;
    }
    if base == "DATE" {
        return CanonicalType::Date;
    }
    if base == "TIME" {
        return CanonicalType::Time;
    }
    if base == "DATETIME" || base.starts_with("TIMESTAMP") {
        return CanonicalType::Timestamp;
    }
    if base.contains("DECIMAL") || base.contains("NUMERIC") {
        return CanonicalType::Decimal;
    }
    // Standard SQLite affinity rules: https://www.sqlite.org/datatype3.html
    if upper.contains("INT") {
        return CanonicalType::Int64;
    }
    if upper.contains("CHAR") || upper.contains("CLOB") || upper.contains("TEXT") {
        return CanonicalType::Text;
    }
    if upper.contains("BLOB") {
        return CanonicalType::Binary;
    }
    if upper.contains("REAL") || upper.contains("FLOA") || upper.contains("DOUB") {
        return CanonicalType::Float64;
    }
    CanonicalType::Unknown
}

#[must_use]
pub fn cell_from_value(value: ValueRef<'_>) -> SqliteCell {
    match value {
        ValueRef::Null => SqliteCell::Null,
        ValueRef::Integer(n) => SqliteCell::Int64(n),
        ValueRef::Real(f) => {
            if f.is_finite() {
                SqliteCell::Float64(f)
            } else {
                SqliteCell::Text(f.to_string())
            }
        }
        ValueRef::Text(bytes) => SqliteCell::Text(String::from_utf8_lossy(bytes).into_owned()),
        ValueRef::Blob(bytes) => SqliteCell::Bytes(bytes.to_vec()),
    }
}

#[must_use]
pub fn param_to_sqlite(param: &Param) -> Value {
    match param {
        Param::Null => Value::Null,
        Param::Boolean(b) => Value::Integer(i64::from(*b)),
        Param::Int64(n) => Value::Integer(*n),
        Param::Float64(f) => Value::Real(*f),
        Param::Text(s) => Value::Text(s.clone()),
        Param::Bytes(b) => Value::Blob(b.clone()),
    }
}

#[must_use]
pub fn estimate_cell_bytes(cell: &SqliteCell) -> usize {
    match cell {
        SqliteCell::Null => 4,
        SqliteCell::Int64(_) => 22,
        SqliteCell::Float64(_) => 24,
        SqliteCell::Text(s) => s.len() + 2,
        SqliteCell::Bytes(b) => b.len().div_ceil(3) * 4 + 2,
    }
}

/// Maps `rusqlite::Error` safely. Row values can appear in runtime step errors, so `ErrorStage::Step`
/// never exposes raw SQLite messages.
#[must_use]
pub fn map_sqlite_error(err: &rusqlite::Error, stage: ErrorStage) -> SqliteError {
    if let rusqlite::Error::SqliteFailure(ffi, msg) = err {
        return match ffi.code {
            ErrorCode::OperationInterrupted => {
                sqlite_error(SqliteErrorKind::Timeout, "the query took too long")
            }
            ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase => {
                sqlite_error(SqliteErrorKind::Damaged, "the SQLite file is damaged")
            }
            ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked => sqlite_error(
                SqliteErrorKind::Busy,
                "the SQLite file is locked because another program is writing to it",
            ),
            ErrorCode::OutOfMemory => sqlite_error(
                SqliteErrorKind::OutOfMemory,
                "the query exceeded the memory limit",
            ),
            ErrorCode::TooBig => sqlite_error(
                SqliteErrorKind::TooLarge,
                "a value or statement exceeded the SQLite size limit",
            ),
            ErrorCode::AuthorizationForStatementDenied => sqlite_error(
                SqliteErrorKind::ReadOnlyViolation,
                "the query uses a disallowed operation or function",
            ),
            ErrorCode::ReadOnly | ErrorCode::PermissionDenied => sqlite_error(
                SqliteErrorKind::ReadOnlyViolation,
                "the SQLite connection is read-only",
            ),
            ErrorCode::CannotOpen => sqlite_error(
                SqliteErrorKind::Damaged,
                "cannot open the SQLite database file",
            ),
            ErrorCode::SystemIoFailure => {
                if ffi.extended_code == rusqlite::ffi::SQLITE_IOERR_SHORT_READ {
                    sqlite_error(
                        SqliteErrorKind::Truncated,
                        "the SQLite file is truncated or incomplete",
                    )
                } else {
                    sqlite_error(SqliteErrorKind::Damaged, "cannot read the SQLite file")
                }
            }
            _ => {
                if stage == ErrorStage::Step {
                    sqlite_error(SqliteErrorKind::SyntaxError, "the query failed")
                } else {
                    let sanitized = sanitize_prepare_message(msg.as_deref());
                    if sanitized.contains("not authorized") || sanitized.contains("unsafe use of") {
                        sqlite_error(
                            SqliteErrorKind::ReadOnlyViolation,
                            "the query uses a disallowed operation or function",
                        )
                    } else {
                        sqlite_error(SqliteErrorKind::SyntaxError, sanitized)
                    }
                }
            }
        };
    }

    match stage {
        ErrorStage::Step => sqlite_error(SqliteErrorKind::SyntaxError, "the query failed"),
        ErrorStage::Open | ErrorStage::Prepare => {
            if matches!(err, rusqlite::Error::NulError(_)) {
                sqlite_error(
                    SqliteErrorKind::InvalidConfig,
                    "SQL statement contains an invalid NUL byte",
                )
            } else {
                sqlite_error(
                    SqliteErrorKind::SyntaxError,
                    "the query could not be prepared",
                )
            }
        }
    }
}

fn sanitize_prepare_message(msg: Option<&str>) -> String {
    let raw = msg.unwrap_or("the query failed");
    let first = raw.lines().next().unwrap_or("the query failed");
    let mut clean: String = first
        .chars()
        .filter(|c| !c.is_control())
        .take(256)
        .collect();
    if clean.trim().is_empty() {
        clean = "the query failed".to_owned();
    }
    clean
}
