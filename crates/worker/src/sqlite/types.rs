//! SQLite type mapping, identifier quoting, cell encoding, and safe error mapping.

use data2dash_protocol::{
    sources::{CanonicalType, ErrorPosition},
    worker::{ColumnInfo, Param, SqliteCell, SqliteError, SqliteErrorKind},
};
use rusqlite::{ErrorCode, Row, types::Value, types::ValueRef};

use super::{sqlite_error, sqlite_error_at};

pub const PREVIEW_MAX_CELL_BYTES: usize = 4096;
pub const PREVIEW_TEXT_TRUNCATE_BYTES: usize = 1024;
/// The brackets and the comma of a row in JSON.
const ROW_JSON_BYTES: usize = 3;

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

/// Copies a row and returns its size in the reply, or `None` as soon as it cannot fit into
/// `budget`. A value that is too large is not copied: many columns can name the same one.
pub fn copy_row(
    row: &Row<'_>,
    width: usize,
    budget: usize,
    shorten: impl Fn(SqliteCell) -> SqliteCell,
) -> rusqlite::Result<Option<(Vec<SqliteCell>, usize)>> {
    let mut cells = Vec::with_capacity(width);
    let mut bytes = ROW_JSON_BYTES;
    for index in 0..width {
        let value = row.get_ref(index)?;
        let raw = match value {
            ValueRef::Text(text) => text.len(),
            ValueRef::Blob(blob) => blob.len(),
            _ => 0,
        };
        if bytes.saturating_add(raw) > budget {
            return Ok(None);
        }
        let cell = shorten(cell_from_value(value));
        bytes = bytes.saturating_add(wire_cell_json_bytes(&cell));
        if bytes > budget {
            return Ok(None);
        }
        cells.push(cell);
    }
    Ok(Some((cells, bytes)))
}

fn cell_from_value(value: ValueRef<'_>) -> SqliteCell {
    match value {
        ValueRef::Null => SqliteCell::Null,
        ValueRef::Integer(n) => SqliteCell::Int64(n),
        ValueRef::Real(f) => {
            if f.is_nan() {
                SqliteCell::Text("NaN".to_owned())
            } else if f == f64::INFINITY {
                SqliteCell::Text("Infinity".to_owned())
            } else if f == f64::NEG_INFINITY {
                SqliteCell::Text("-Infinity".to_owned())
            } else {
                SqliteCell::Float64(f)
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

/// Returns the exact JSON byte cost of a serialized [`SqliteCell`] (plus comma separator).
fn wire_cell_json_bytes(cell: &SqliteCell) -> usize {
    match cell {
        SqliteCell::Null => 7, // "Null",
        SqliteCell::Int64(n) => {
            let digits = if *n == 0 {
                1
            } else {
                n.unsigned_abs().ilog10() as usize + 1 + usize::from(*n < 0)
            };
            12 + digits // {"Int64":123},
        }
        SqliteCell::Float64(f) => {
            let text = f.to_string();
            14 + text.len() // {"Float64":1.5},
        }
        SqliteCell::Text(s) => 12 + quoted_json_str_len(s), // {"Text":"..."},
        SqliteCell::Bytes(b) => 13 + b.len().div_ceil(3) * 4, // {"Bytes":"..."},
    }
}

#[must_use]
pub fn wire_header_json_bytes(columns: &[ColumnInfo]) -> usize {
    serde_json::to_vec(columns)
        .map_or_else(|_| columns.len() * 64, |v| v.len())
        .saturating_add(128)
}

fn quoted_json_str_len(s: &str) -> usize {
    let mut extra = 0usize;
    for b in s.bytes() {
        match b {
            b'"' | b'\\' | b'\n' | b'\r' | b'\t' | 0x08 | 0x0C => extra += 1,
            0x00..=0x1F => extra += 5, // \u00xx
            _ => {}
        }
    }
    s.len() + extra
}

/// Shortens oversized preview cells so a single large blob or text value never bloats or fails
/// a preview page. Large blobs are sent only as size and type.
#[must_use]
pub fn shorten_preview_cell(cell: SqliteCell) -> SqliteCell {
    match cell {
        SqliteCell::Bytes(b) if b.len() > PREVIEW_MAX_CELL_BYTES => {
            SqliteCell::Text(format!("[blob, {} bytes]", b.len()))
        }
        SqliteCell::Text(s) if s.len() > PREVIEW_MAX_CELL_BYTES => {
            let total = s.len();
            let mut end = PREVIEW_TEXT_TRUNCATE_BYTES.min(total);
            while end > 0 && !s.is_char_boundary(end) {
                end -= 1;
            }
            SqliteCell::Text(format!("{}… [{total} bytes]", &s[..end]))
        }
        other => other,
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
