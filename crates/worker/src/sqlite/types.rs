//! SQLite type mapping, identifier quoting, cell encoding, and safe error mapping.

use data2dash_protocol::{
    sources::{CanonicalType, ErrorPosition},
    worker::{Param, SqliteError, SqliteErrorKind},
};
use rusqlite::{ErrorCode, types::Value};
use time::{
    OffsetDateTime, PrimitiveDateTime, UtcOffset,
    format_description::well_known::{Iso8601, Rfc3339},
};

use super::{sqlite_error, sqlite_error_at};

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

pub fn param_to_sqlite(param: &Param) -> Result<Value, SqliteError> {
    match param {
        Param::Null => Ok(Value::Null),
        Param::Boolean(b) => Ok(Value::Integer(i64::from(*b))),
        Param::Int64(n) => Ok(Value::Integer(*n)),
        Param::Float64(f) => {
            if !f.is_finite() {
                return Err(sqlite_error(
                    SqliteErrorKind::ValueError,
                    "non-finite floating-point parameters are not supported",
                ));
            }
            Ok(Value::Real(*f))
        }
        Param::Decimal(s) => decimal_to_sqlite(s),
        Param::Text(s) => Ok(Value::Text(s.clone())),
        Param::Date(d) => Ok(Value::Text(d.to_string())),
        Param::Timestamp(s) => timestamp_to_sqlite_utc(s).map(Value::Text),
        Param::Bytes(b) => Ok(Value::Blob(b.clone())),
    }
}

/// Converts a validated decimal string to SQLite `INTEGER` (when whole and within `i64`) or
/// `REAL` (when representable within 15 significant digits in finite `f64`), refusing decimals that
/// would silently lose precision.
fn decimal_to_sqlite(raw: &str) -> Result<Value, SqliteError> {
    let s = raw.trim();
    let (neg, rest) = if let Some(r) = s.strip_prefix('-') {
        (true, r)
    } else if let Some(r) = s.strip_prefix('+') {
        (false, r)
    } else {
        (false, s)
    };
    let (int_raw, frac_raw) = rest.split_once('.').unwrap_or((rest, ""));
    if int_raw.is_empty()
        || !int_raw.bytes().all(|b| b.is_ascii_digit())
        || (rest.contains('.') && frac_raw.is_empty())
        || !frac_raw.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(sqlite_error(
            SqliteErrorKind::ValueError,
            "decimal parameter has invalid format",
        ));
    }

    let int_trimmed = int_raw.trim_start_matches('0');
    let frac_trimmed = frac_raw.trim_end_matches('0');

    if int_trimmed.is_empty() && frac_trimmed.is_empty() {
        return Ok(Value::Integer(0));
    }

    if frac_trimmed.is_empty() {
        let signed = if neg {
            format!("-{int_trimmed}")
        } else {
            int_trimmed.to_owned()
        };
        if let Ok(n) = signed.parse::<i64>() {
            return Ok(Value::Integer(n));
        }
    }

    // Count significant decimal digits from first non-zero digit to last non-zero digit.
    let sig_digits = if !int_trimmed.is_empty() {
        let total = int_trimmed.len() + frac_trimmed.len();
        if frac_trimmed.is_empty() {
            int_trimmed.trim_end_matches('0').len()
        } else {
            total
        }
    } else {
        frac_trimmed.trim_start_matches('0').len()
    };

    if sig_digits > 15 {
        return Err(sqlite_error(
            SqliteErrorKind::ValueError,
            "decimal parameter exceeds SQLite numeric precision",
        ));
    }

    let parsed: f64 = s.parse().map_err(|_| {
        sqlite_error(
            SqliteErrorKind::ValueError,
            "decimal parameter cannot be represented as a number",
        )
    })?;
    if !parsed.is_finite() || parsed == 0.0 {
        return Err(sqlite_error(
            SqliteErrorKind::ValueError,
            "decimal parameter is out of SQLite numeric range",
        ));
    }
    Ok(Value::Real(parsed))
}

fn timestamp_to_sqlite_utc(raw: &str) -> Result<String, SqliteError> {
    let s = raw.trim();
    let normalized = normalize_space_separator(s);
    let utc = if has_explicit_offset(&normalized) {
        OffsetDateTime::parse(&normalized, &Rfc3339)
            .map_err(|_| {
                sqlite_error(
                    SqliteErrorKind::ValueError,
                    "timestamp parameter has invalid format",
                )
            })?
            .to_offset(UtcOffset::UTC)
    } else {
        PrimitiveDateTime::parse(&normalized, &Iso8601::DATE_TIME)
            .map_err(|_| {
                sqlite_error(
                    SqliteErrorKind::ValueError,
                    "timestamp parameter has invalid format",
                )
            })?
            .assume_utc()
    };
    let micros = utc.microsecond();
    if micros == 0 {
        Ok(format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
            utc.year(),
            utc.month() as u8,
            utc.day(),
            utc.hour(),
            utc.minute(),
            utc.second()
        ))
    } else {
        let mut frac = format!("{micros:06}");
        while frac.ends_with('0') {
            frac.pop();
        }
        Ok(format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{frac}Z",
            utc.year(),
            utc.month() as u8,
            utc.day(),
            utc.hour(),
            utc.minute(),
            utc.second()
        ))
    }
}

fn normalize_space_separator(s: &str) -> String {
    if let Some((date_part, time_part)) = s.split_once(' ') {
        format!("{date_part}T{time_part}")
    } else {
        s.to_owned()
    }
}

fn has_explicit_offset(iso_dt: &str) -> bool {
    let Some((_, time_part)) = iso_dt.split_once(['T', 't']) else {
        return false;
    };
    time_part.contains(['Z', 'z', '+', '-'])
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
