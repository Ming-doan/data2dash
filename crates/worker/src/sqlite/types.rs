//! SQLite type mapping, identifier quoting, cell encoding, and safe error mapping.

use data2dash_protocol::{
    sources::{CanonicalType, ErrorPosition},
    worker::{Param, SqliteError, SqliteErrorKind},
};
use rusqlite::{ErrorCode, types::Value};

use super::{sqlite_error, sqlite_error_at};

pub const PREVIEW_MAX_CELL_BYTES: usize = 4096;
pub const PREVIEW_TEXT_TRUNCATE_BYTES: usize = 1024;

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
pub fn param_to_sqlite(param: &Param) -> Value {
    match param {
        Param::Null => Value::Null,
        Param::Boolean(b) => Value::Integer(i64::from(*b)),
        Param::Int64(n) => Value::Integer(*n),
        Param::Float64(f) => Value::Real(*f),
        Param::Decimal(s) | Param::Text(s) | Param::Timestamp(s) => Value::Text(s.clone()),
        Param::Date(d) => Value::Text(d.to_string()),
        Param::Bytes(b) => Value::Blob(b.clone()),
    }
}

/// Maps `rusqlite::Error` safely. Row values can appear in runtime step errors, so `ErrorStage::Step`
/// never exposes raw SQLite messages.
#[must_use]
pub fn map_sqlite_error(err: &rusqlite::Error, stage: ErrorStage) -> SqliteError {
    map_sqlite_error_with_sql(err, stage, None)
}

/// Maps `rusqlite::Error` for user SQL queries, attaching a 1-based `(line, column)` position
/// for prepare errors when available.
#[must_use]
pub fn map_sqlite_query_error(err: &rusqlite::Error, stage: ErrorStage, sql: &str) -> SqliteError {
    map_sqlite_error_with_sql(err, stage, Some(sql))
}

fn map_sqlite_error_with_sql(
    err: &rusqlite::Error,
    stage: ErrorStage,
    sql: Option<&str>,
) -> SqliteError {
    if let rusqlite::Error::SqlInputError {
        error,
        msg,
        sql: err_sql,
        offset,
    } = err
    {
        if stage == ErrorStage::Step {
            return sqlite_error(
                SqliteErrorKind::ValueError,
                "a value is not valid for this operation",
            );
        }
        let source_sql = sql.unwrap_or(err_sql);
        let position = usize::try_from(*offset)
            .ok()
            .map(|off| ErrorPosition::from_byte_offset(source_sql, off))
            .or_else(|| infer_sqlite_prepare_position(msg, sql));
        return map_ffi_error(
            error.code,
            error.extended_code,
            Some(msg.as_str()),
            stage,
            position,
        );
    }

    if let rusqlite::Error::SqliteFailure(ffi, msg) = err {
        let position = if stage == ErrorStage::Prepare {
            infer_sqlite_prepare_position(msg.as_deref().unwrap_or(""), sql)
        } else {
            None
        };
        return map_ffi_error(ffi.code, ffi.extended_code, msg.as_deref(), stage, position);
    }

    match stage {
        ErrorStage::Step => sqlite_error(
            SqliteErrorKind::ValueError,
            "a value is not valid for this operation",
        ),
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

fn map_ffi_error(
    code: ErrorCode,
    extended_code: i32,
    msg: Option<&str>,
    stage: ErrorStage,
    position: Option<ErrorPosition>,
) -> SqliteError {
    match code {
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
        ErrorCode::AuthorizationForStatementDenied => sqlite_error_at(
            SqliteErrorKind::ReadOnlyViolation,
            "the query uses a disallowed operation or function",
            position,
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
            if extended_code == rusqlite::ffi::SQLITE_IOERR_SHORT_READ {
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
                sqlite_error(
                    SqliteErrorKind::ValueError,
                    "a value is not valid for this operation",
                )
            } else {
                let sanitized = sanitize_prepare_message(msg);
                if sanitized.contains("not authorized") || sanitized.contains("unsafe use of") {
                    sqlite_error_at(
                        SqliteErrorKind::ReadOnlyViolation,
                        "the query uses a disallowed operation or function",
                        position,
                    )
                } else {
                    sqlite_error_at(SqliteErrorKind::SyntaxError, sanitized, position)
                }
            }
        }
    }
}

fn infer_sqlite_prepare_position(msg: &str, sql: Option<&str>) -> Option<ErrorPosition> {
    let sql = sql?;
    if msg.contains("incomplete input") {
        return Some(ErrorPosition::from_byte_offset(sql, sql.len()));
    }
    if let Some(tbl) = msg.strip_prefix("no such table: ").map(str::trim)
        && !tbl.is_empty()
    {
        let mut matches = sql.match_indices(tbl);
        if let Some((idx, _)) = matches.next()
            && matches.next().is_none()
        {
            return Some(ErrorPosition::from_byte_offset(sql, idx));
        }
    }
    None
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
