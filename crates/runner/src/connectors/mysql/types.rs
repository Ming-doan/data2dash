use data2dash_protocol::sources::CanonicalType;
use mysql_async::{
    Column, Row, Value,
    consts::{ColumnFlags, ColumnType},
};

use crate::connectors::{
    CellValue, ConnectorError, JsonRowWriter, QueryColumn, QueryParam, ResultColumn,
    RowBudgetExceeded,
};

const BINARY_CHARSET_ID: u16 = 63;

#[must_use]
pub fn map_discovered_canonical_type(
    data_type: &str,
    column_type: &str,
    charset_name: Option<&str>,
) -> CanonicalType {
    let dt = data_type.to_ascii_lowercase();
    let ct = column_type.to_ascii_lowercase();
    match dt.as_str() {
        "tinyint" | "smallint" | "mediumint" | "int" | "integer" | "year" => CanonicalType::Int64,
        "bigint" => {
            if ct.contains("unsigned") {
                CanonicalType::Uint64
            } else {
                CanonicalType::Int64
            }
        }
        "bit" => CanonicalType::Uint64,
        "float" | "double" | "real" => CanonicalType::Float64,
        "decimal" | "numeric" | "dec" | "fixed" => CanonicalType::Decimal,
        "bool" | "boolean" => CanonicalType::Boolean,
        "date" => CanonicalType::Date,
        "time" => CanonicalType::Time,
        "datetime" => CanonicalType::Timestamp,
        "timestamp" => CanonicalType::TimestampTz,
        "json" => CanonicalType::Json,
        "uuid" => CanonicalType::Uuid,
        "binary" | "varbinary" | "tinyblob" | "blob" | "mediumblob" | "longblob" | "geometry"
        | "point" | "linestring" | "polygon" | "multipoint" | "multilinestring"
        | "multipolygon" | "geometrycollection" | "vector" => CanonicalType::Binary,
        "char" | "varchar" | "tinytext" | "text" | "mediumtext" | "longtext" | "enum" | "set" => {
            if charset_name.is_some_and(|cs| cs.eq_ignore_ascii_case("binary")) {
                CanonicalType::Binary
            } else {
                CanonicalType::Text
            }
        }
        _ => CanonicalType::Unknown,
    }
}

#[must_use]
pub fn result_column_canonical_type(col: &Column) -> CanonicalType {
    let flags = col.flags();
    let is_binary_charset = col.character_set() == BINARY_CHARSET_ID;
    match col.column_type() {
        ColumnType::MYSQL_TYPE_TINY
        | ColumnType::MYSQL_TYPE_SHORT
        | ColumnType::MYSQL_TYPE_INT24
        | ColumnType::MYSQL_TYPE_LONG
        | ColumnType::MYSQL_TYPE_YEAR => CanonicalType::Int64,
        ColumnType::MYSQL_TYPE_LONGLONG => {
            if flags.contains(ColumnFlags::UNSIGNED_FLAG) {
                CanonicalType::Uint64
            } else {
                CanonicalType::Int64
            }
        }
        ColumnType::MYSQL_TYPE_BIT => CanonicalType::Uint64,
        ColumnType::MYSQL_TYPE_FLOAT | ColumnType::MYSQL_TYPE_DOUBLE => CanonicalType::Float64,
        ColumnType::MYSQL_TYPE_DECIMAL | ColumnType::MYSQL_TYPE_NEWDECIMAL => {
            CanonicalType::Decimal
        }
        ColumnType::MYSQL_TYPE_DATE | ColumnType::MYSQL_TYPE_NEWDATE => CanonicalType::Date,
        ColumnType::MYSQL_TYPE_TIME | ColumnType::MYSQL_TYPE_TIME2 => CanonicalType::Time,
        ColumnType::MYSQL_TYPE_DATETIME | ColumnType::MYSQL_TYPE_DATETIME2 => {
            CanonicalType::Timestamp
        }
        ColumnType::MYSQL_TYPE_TIMESTAMP | ColumnType::MYSQL_TYPE_TIMESTAMP2 => {
            CanonicalType::TimestampTz
        }
        ColumnType::MYSQL_TYPE_JSON => CanonicalType::Json,
        ColumnType::MYSQL_TYPE_ENUM | ColumnType::MYSQL_TYPE_SET => CanonicalType::Text,
        ColumnType::MYSQL_TYPE_GEOMETRY | ColumnType::MYSQL_TYPE_VECTOR => CanonicalType::Binary,
        ColumnType::MYSQL_TYPE_STRING
        | ColumnType::MYSQL_TYPE_VAR_STRING
        | ColumnType::MYSQL_TYPE_VARCHAR
        | ColumnType::MYSQL_TYPE_TINY_BLOB
        | ColumnType::MYSQL_TYPE_BLOB
        | ColumnType::MYSQL_TYPE_MEDIUM_BLOB
        | ColumnType::MYSQL_TYPE_LONG_BLOB => {
            if flags.contains(ColumnFlags::ENUM_FLAG) || flags.contains(ColumnFlags::SET_FLAG) {
                CanonicalType::Text
            } else if is_binary_charset {
                CanonicalType::Binary
            } else {
                CanonicalType::Text
            }
        }
        ColumnType::MYSQL_TYPE_NULL
        | ColumnType::MYSQL_TYPE_TYPED_ARRAY
        | ColumnType::MYSQL_TYPE_UNKNOWN => CanonicalType::Unknown,
    }
}

#[must_use]
pub fn result_column_type_name(col: &Column) -> String {
    let flags = col.flags();
    let unsigned = if flags.contains(ColumnFlags::UNSIGNED_FLAG) {
        " unsigned"
    } else {
        ""
    };
    let is_binary_charset = col.character_set() == BINARY_CHARSET_ID;
    match col.column_type() {
        ColumnType::MYSQL_TYPE_TINY => format!("tinyint{unsigned}"),
        ColumnType::MYSQL_TYPE_SHORT => format!("smallint{unsigned}"),
        ColumnType::MYSQL_TYPE_INT24 => format!("mediumint{unsigned}"),
        ColumnType::MYSQL_TYPE_LONG => format!("int{unsigned}"),
        ColumnType::MYSQL_TYPE_LONGLONG => format!("bigint{unsigned}"),
        ColumnType::MYSQL_TYPE_FLOAT => format!("float{unsigned}"),
        ColumnType::MYSQL_TYPE_DOUBLE => format!("double{unsigned}"),
        ColumnType::MYSQL_TYPE_DECIMAL | ColumnType::MYSQL_TYPE_NEWDECIMAL => "decimal".to_owned(),
        ColumnType::MYSQL_TYPE_DATE | ColumnType::MYSQL_TYPE_NEWDATE => "date".to_owned(),
        ColumnType::MYSQL_TYPE_TIME | ColumnType::MYSQL_TYPE_TIME2 => "time".to_owned(),
        ColumnType::MYSQL_TYPE_DATETIME | ColumnType::MYSQL_TYPE_DATETIME2 => "datetime".to_owned(),
        ColumnType::MYSQL_TYPE_TIMESTAMP | ColumnType::MYSQL_TYPE_TIMESTAMP2 => {
            "timestamp".to_owned()
        }
        ColumnType::MYSQL_TYPE_YEAR => "year".to_owned(),
        ColumnType::MYSQL_TYPE_BIT => "bit".to_owned(),
        ColumnType::MYSQL_TYPE_JSON => "json".to_owned(),
        ColumnType::MYSQL_TYPE_ENUM => "enum".to_owned(),
        ColumnType::MYSQL_TYPE_SET => "set".to_owned(),
        ColumnType::MYSQL_TYPE_GEOMETRY => "geometry".to_owned(),
        ColumnType::MYSQL_TYPE_VECTOR => "vector".to_owned(),
        ColumnType::MYSQL_TYPE_TINY_BLOB => if is_binary_charset {
            "tinyblob"
        } else {
            "tinytext"
        }
        .to_owned(),
        ColumnType::MYSQL_TYPE_BLOB => if is_binary_charset { "blob" } else { "text" }.to_owned(),
        ColumnType::MYSQL_TYPE_MEDIUM_BLOB => if is_binary_charset {
            "mediumblob"
        } else {
            "mediumtext"
        }
        .to_owned(),
        ColumnType::MYSQL_TYPE_LONG_BLOB => if is_binary_charset {
            "longblob"
        } else {
            "longtext"
        }
        .to_owned(),
        ColumnType::MYSQL_TYPE_STRING => {
            if flags.contains(ColumnFlags::ENUM_FLAG) {
                "enum".to_owned()
            } else if flags.contains(ColumnFlags::SET_FLAG) {
                "set".to_owned()
            } else if is_binary_charset {
                "binary".to_owned()
            } else {
                "char".to_owned()
            }
        }
        ColumnType::MYSQL_TYPE_VAR_STRING | ColumnType::MYSQL_TYPE_VARCHAR => {
            if is_binary_charset {
                "varbinary"
            } else {
                "varchar"
            }
            .to_owned()
        }
        ColumnType::MYSQL_TYPE_NULL => "null".to_owned(),
        ColumnType::MYSQL_TYPE_TYPED_ARRAY | ColumnType::MYSQL_TYPE_UNKNOWN => "unknown".to_owned(),
    }
}

#[must_use]
pub fn result_column_from_mysql(col: &Column) -> ResultColumn {
    ResultColumn {
        name: col.name_str().into_owned(),
        data_type: result_column_type_name(col),
        canonical_type: result_column_canonical_type(col),
    }
}

#[must_use]
pub fn query_column_from_mysql(col: &Column) -> QueryColumn {
    let canonical_type = result_column_canonical_type(col);
    let (precision, scale) = match col.column_type() {
        ColumnType::MYSQL_TYPE_DECIMAL | ColumnType::MYSQL_TYPE_NEWDECIMAL => {
            let decimals = col.decimals();
            let scale = i32::from(decimals);
            let total = col.column_length();
            let sign_len = u32::from(!col.flags().contains(ColumnFlags::UNSIGNED_FLAG));
            let dot_len = u32::from(decimals > 0);
            let precision = total.checked_sub(sign_len + dot_len).filter(|&p| p > 0);
            (precision, Some(scale))
        }
        _ => (None, None),
    };
    QueryColumn {
        name: col.name_str().into_owned(),
        data_type: result_column_type_name(col),
        canonical_type,
        precision,
        scale,
    }
}

fn decode_utf8(bytes: Vec<u8>) -> Result<String, ConnectorError> {
    String::from_utf8(bytes).map_err(|_| {
        ConnectorError::new(
            data2dash_protocol::sources::ConnectorErrorCode::Internal,
            "received non-UTF-8 text value from server",
        )
    })
}

fn decode_utf8_ref(bytes: &[u8]) -> Result<&str, ConnectorError> {
    std::str::from_utf8(bytes).map_err(|_| {
        ConnectorError::new(
            data2dash_protocol::sources::ConnectorErrorCode::Internal,
            "received non-UTF-8 text value from server",
        )
    })
}

fn bit_bytes_to_u64(bytes: &[u8]) -> Option<u64> {
    if bytes.is_empty() || bytes.len() > 8 {
        return None;
    }
    let mut padded = [0u8; 8];
    let offset = 8 - bytes.len();
    padded[offset..].copy_from_slice(bytes);
    Some(u64::from_be_bytes(padded))
}

fn format_date(year: u16, month: u8, day: u8) -> String {
    format!("{year:04}-{month:02}-{day:02}")
}

fn format_fractional(micros: u32) -> String {
    if micros == 0 {
        String::new()
    } else {
        let base = format!(".{micros:06}");
        base.trim_end_matches('0').to_owned()
    }
}

fn format_datetime(
    year: u16,
    month: u8,
    day: u8,
    hour: u8,
    minute: u8,
    second: u8,
    micros: u32,
) -> String {
    let frac = format_fractional(micros);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}{frac}")
}

fn format_time(neg: bool, days: u32, hours: u8, minutes: u8, seconds: u8, micros: u32) -> String {
    let total_hours = days.saturating_mul(24).saturating_add(u32::from(hours));
    let sign = if neg { "-" } else { "" };
    let frac = format_fractional(micros);
    format!("{sign}{total_hours:02}:{minutes:02}:{seconds:02}{frac}")
}

fn trim_trailing_fraction(s: &str) -> String {
    if let Some((head, frac)) = s.split_once('.') {
        let trimmed = frac.trim_end_matches('0');
        if trimmed.is_empty() {
            head.to_owned()
        } else {
            format!("{head}.{trimmed}")
        }
    } else {
        s.to_owned()
    }
}

fn normalize_datetime_text(s: &str, suffix: &str) -> String {
    let iso = s.replacen(' ', "T", 1);
    let trimmed = trim_trailing_fraction(&iso);
    if suffix.is_empty() || trimmed.ends_with(suffix) {
        trimmed
    } else {
        format!("{trimmed}{suffix}")
    }
}

/// Keeps the shortest decimal text of a `FLOAT`: 0.1 stays 0.1, not 0.10000000149011612.
fn widen_float(value: f32) -> f64 {
    if value.is_finite() {
        value
            .to_string()
            .parse()
            .unwrap_or_else(|_| f64::from(value))
    } else {
        f64::from(value)
    }
}

fn format_decimal_float(value: f64) -> String {
    if value.is_nan() {
        "NaN".to_owned()
    } else if value == f64::INFINITY {
        "Infinity".to_owned()
    } else if value == f64::NEG_INFINITY {
        "-Infinity".to_owned()
    } else {
        value.to_string()
    }
}

pub fn decode_mysql_row_to_json(
    row: &Row,
    buf: &mut Vec<u8>,
    max_bytes: usize,
) -> Result<Result<(), RowBudgetExceeded>, ConnectorError> {
    let mut writer = match JsonRowWriter::begin(buf, max_bytes) {
        Ok(w) => w,
        Err(exceeded) => return Ok(Err(exceeded)),
    };
    let cols = row.columns_ref();
    for (idx, col) in cols.iter().enumerate() {
        if writer.begin_cell().is_err() {
            return Ok(Err(RowBudgetExceeded));
        }
        let val = row.as_ref(idx).unwrap_or(&Value::NULL);
        match write_mysql_value_to_json(col, val, &mut writer)? {
            Ok(()) => {}
            Err(exceeded) => return Ok(Err(exceeded)),
        }
    }
    match writer.finish() {
        Ok(_) => Ok(Ok(())),
        Err(exceeded) => Ok(Err(exceeded)),
    }
}

fn write_mysql_value_to_json(
    col: &Column,
    value: &Value,
    writer: &mut JsonRowWriter<'_>,
) -> Result<Result<(), RowBudgetExceeded>, ConnectorError> {
    if matches!(value, Value::NULL) {
        return Ok(writer.write_null());
    }
    let canonical = result_column_canonical_type(col);
    match canonical {
        CanonicalType::Uint64 => {
            if col.column_type() == ColumnType::MYSQL_TYPE_BIT {
                return match value {
                    Value::Bytes(bytes) => match bit_bytes_to_u64(bytes) {
                        Some(v) => Ok(writer.write_u64(v)),
                        None => Ok(writer.write_base64(bytes)),
                    },
                    Value::UInt(u) => Ok(writer.write_u64(*u)),
                    Value::Int(i) => Ok(writer.write_u64(*i as u64)),
                    other => write_mysql_fallback(other, writer),
                };
            }
            match value {
                Value::UInt(u) => Ok(writer.write_u64(*u)),
                Value::Int(i) => Ok(writer.write_u64(*i as u64)),
                Value::Bytes(bytes) => {
                    let s = decode_utf8_ref(bytes)?;
                    let parsed = s.trim().parse::<u64>().map_err(|_| {
                        ConnectorError::new(
                            data2dash_protocol::sources::ConnectorErrorCode::Internal,
                            "invalid unsigned integer value from server",
                        )
                    })?;
                    Ok(writer.write_u64(parsed))
                }
                other => write_mysql_fallback(other, writer),
            }
        }
        CanonicalType::Int64 => match value {
            Value::Int(i) => Ok(writer.write_i64(*i)),
            Value::UInt(u) => match i64::try_from(*u) {
                Ok(i) => Ok(writer.write_i64(i)),
                Err(_) => Ok(writer.write_u64(*u)),
            },
            Value::Bytes(bytes) => {
                let s = decode_utf8_ref(bytes)?;
                let parsed = s.trim().parse::<i64>().map_err(|_| {
                    ConnectorError::new(
                        data2dash_protocol::sources::ConnectorErrorCode::Internal,
                        "invalid integer value from server",
                    )
                })?;
                Ok(writer.write_i64(parsed))
            }
            other => write_mysql_fallback(other, writer),
        },
        CanonicalType::Float64 => match value {
            Value::Float(f) => Ok(writer.write_f64(widen_float(*f))),
            Value::Double(d) => Ok(writer.write_f64(*d)),
            Value::Int(i) => Ok(writer.write_f64(*i as f64)),
            Value::UInt(u) => Ok(writer.write_f64(*u as f64)),
            Value::Bytes(bytes) => {
                let s = decode_utf8_ref(bytes)?;
                let parsed = s.trim().parse::<f64>().map_err(|_| {
                    ConnectorError::new(
                        data2dash_protocol::sources::ConnectorErrorCode::Internal,
                        "invalid float value from server",
                    )
                })?;
                Ok(writer.write_f64(parsed))
            }
            other => write_mysql_fallback(other, writer),
        },
        CanonicalType::Decimal => match value {
            Value::Bytes(bytes) => Ok(writer.write_str(decode_utf8_ref(bytes)?)),
            Value::Int(i) => Ok(writer.write_i64(*i)),
            Value::UInt(u) => Ok(writer.write_u64(*u)),
            Value::Float(f) => Ok(writer.write_str(&format_decimal_float(widen_float(*f)))),
            Value::Double(d) => Ok(writer.write_str(&format_decimal_float(*d))),
            other => write_mysql_fallback(other, writer),
        },
        CanonicalType::Date => match value {
            Value::Date(y, m, d, _, _, _, _) => Ok(writer.write_str(&format_date(*y, *m, *d))),
            Value::Bytes(bytes) => Ok(writer.write_str(decode_utf8_ref(bytes)?)),
            other => write_mysql_fallback(other, writer),
        },
        CanonicalType::Time => match value {
            Value::Time(neg, days, hours, mins, secs, micros) => {
                Ok(writer.write_str(&format_time(*neg, *days, *hours, *mins, *secs, *micros)))
            }
            Value::Bytes(bytes) => {
                Ok(writer.write_str(&trim_trailing_fraction(decode_utf8_ref(bytes)?)))
            }
            other => write_mysql_fallback(other, writer),
        },
        CanonicalType::Timestamp => match value {
            Value::Date(y, m, d, h, min, s, micros) => {
                Ok(writer.write_str(&format_datetime(*y, *m, *d, *h, *min, *s, *micros)))
            }
            Value::Bytes(bytes) => {
                Ok(writer.write_str(&normalize_datetime_text(decode_utf8_ref(bytes)?, "")))
            }
            other => write_mysql_fallback(other, writer),
        },
        CanonicalType::TimestampTz => match value {
            Value::Date(y, m, d, h, min, s, micros) => {
                let mut formatted = format_datetime(*y, *m, *d, *h, *min, *s, *micros);
                formatted.push('Z');
                Ok(writer.write_str(&formatted))
            }
            Value::Bytes(bytes) => {
                Ok(writer.write_str(&normalize_datetime_text(decode_utf8_ref(bytes)?, "Z")))
            }
            other => write_mysql_fallback(other, writer),
        },
        CanonicalType::Json => match value {
            Value::Bytes(bytes) => Ok(writer.write_str(decode_utf8_ref(bytes)?)),
            other => write_mysql_fallback(other, writer),
        },
        CanonicalType::Binary => match value {
            Value::Bytes(bytes) => Ok(writer.write_base64(bytes)),
            other => write_mysql_fallback(other, writer),
        },
        CanonicalType::Text
        | CanonicalType::Uuid
        | CanonicalType::Boolean
        | CanonicalType::Array
        | CanonicalType::Unknown => write_mysql_fallback(value, writer),
    }
}

fn write_mysql_fallback(
    value: &Value,
    writer: &mut JsonRowWriter<'_>,
) -> Result<Result<(), RowBudgetExceeded>, ConnectorError> {
    Ok(match value {
        Value::NULL => writer.write_null(),
        Value::Bytes(bytes) => match std::str::from_utf8(bytes) {
            Ok(s) => writer.write_str(s),
            Err(_) => writer.write_base64(bytes),
        },
        Value::Int(i) => writer.write_i64(*i),
        Value::UInt(u) => writer.write_u64(*u),
        Value::Float(f) => writer.write_f64(widen_float(*f)),
        Value::Double(d) => writer.write_f64(*d),
        Value::Date(y, m, d, 0, 0, 0, 0) => writer.write_str(&format_date(*y, *m, *d)),
        Value::Date(y, m, d, h, min, s, micros) => {
            writer.write_str(&format_datetime(*y, *m, *d, *h, *min, *s, *micros))
        }
        Value::Time(neg, days, hours, mins, secs, micros) => {
            writer.write_str(&format_time(*neg, *days, *hours, *mins, *secs, *micros))
        }
    })
}

pub fn cell_from_mysql(col: &Column, value: Value) -> Result<CellValue, ConnectorError> {
    if matches!(value, Value::NULL) {
        return Ok(CellValue::Null);
    }

    let canonical = result_column_canonical_type(col);
    match canonical {
        CanonicalType::Uint64 => {
            if col.column_type() == ColumnType::MYSQL_TYPE_BIT {
                return match value {
                    Value::Bytes(bytes) => match bit_bytes_to_u64(&bytes) {
                        Some(v) => Ok(CellValue::Uint64(v)),
                        None => Ok(CellValue::Bytes(bytes)),
                    },
                    Value::UInt(u) => Ok(CellValue::Uint64(u)),
                    Value::Int(i) => Ok(CellValue::Uint64(i as u64)),
                    other => fallback_cell(other),
                };
            }
            match value {
                Value::UInt(u) => Ok(CellValue::Uint64(u)),
                Value::Int(i) => Ok(CellValue::Uint64(i as u64)),
                Value::Bytes(bytes) => {
                    let s = decode_utf8(bytes)?;
                    let parsed = s.trim().parse::<u64>().map_err(|_| {
                        ConnectorError::new(
                            data2dash_protocol::sources::ConnectorErrorCode::Internal,
                            "invalid unsigned integer value from server",
                        )
                    })?;
                    Ok(CellValue::Uint64(parsed))
                }
                other => fallback_cell(other),
            }
        }
        CanonicalType::Int64 => match value {
            Value::Int(i) => Ok(CellValue::Int64(i)),
            Value::UInt(u) => match i64::try_from(u) {
                Ok(i) => Ok(CellValue::Int64(i)),
                Err(_) => Ok(CellValue::Uint64(u)),
            },
            Value::Bytes(bytes) => {
                let s = decode_utf8(bytes)?;
                let parsed = s.trim().parse::<i64>().map_err(|_| {
                    ConnectorError::new(
                        data2dash_protocol::sources::ConnectorErrorCode::Internal,
                        "invalid integer value from server",
                    )
                })?;
                Ok(CellValue::Int64(parsed))
            }
            other => fallback_cell(other),
        },
        CanonicalType::Float64 => match value {
            Value::Float(f) => Ok(CellValue::Float64(widen_float(f))),
            Value::Double(d) => Ok(CellValue::Float64(d)),
            Value::Int(i) => Ok(CellValue::Float64(i as f64)),
            Value::UInt(u) => Ok(CellValue::Float64(u as f64)),
            Value::Bytes(bytes) => {
                let s = decode_utf8(bytes)?;
                let parsed = s.trim().parse::<f64>().map_err(|_| {
                    ConnectorError::new(
                        data2dash_protocol::sources::ConnectorErrorCode::Internal,
                        "invalid float value from server",
                    )
                })?;
                Ok(CellValue::Float64(parsed))
            }
            other => fallback_cell(other),
        },
        CanonicalType::Decimal => match value {
            Value::Bytes(bytes) => Ok(CellValue::Decimal(decode_utf8(bytes)?)),
            Value::Int(i) => Ok(CellValue::Decimal(i.to_string())),
            Value::UInt(u) => Ok(CellValue::Decimal(u.to_string())),
            Value::Float(f) => Ok(CellValue::Decimal(format_decimal_float(widen_float(f)))),
            Value::Double(d) => Ok(CellValue::Decimal(format_decimal_float(d))),
            other => fallback_cell(other),
        },
        CanonicalType::Date => match value {
            Value::Date(y, m, d, _, _, _, _) => Ok(CellValue::Date(format_date(y, m, d))),
            Value::Bytes(bytes) => Ok(CellValue::Date(decode_utf8(bytes)?)),
            other => fallback_cell(other),
        },
        CanonicalType::Time => match value {
            Value::Time(neg, days, hours, mins, secs, micros) => Ok(CellValue::Time(format_time(
                neg, days, hours, mins, secs, micros,
            ))),
            Value::Bytes(bytes) => Ok(CellValue::Time(trim_trailing_fraction(&decode_utf8(
                bytes,
            )?))),
            other => fallback_cell(other),
        },
        CanonicalType::Timestamp => match value {
            Value::Date(y, m, d, h, min, s, micros) => Ok(CellValue::Timestamp(format_datetime(
                y, m, d, h, min, s, micros,
            ))),
            Value::Bytes(bytes) => Ok(CellValue::Timestamp(normalize_datetime_text(
                &decode_utf8(bytes)?,
                "",
            ))),
            other => fallback_cell(other),
        },
        CanonicalType::TimestampTz => match value {
            Value::Date(y, m, d, h, min, s, micros) => {
                let mut formatted = format_datetime(y, m, d, h, min, s, micros);
                formatted.push('Z');
                Ok(CellValue::TimestampTz(formatted))
            }
            Value::Bytes(bytes) => Ok(CellValue::TimestampTz(normalize_datetime_text(
                &decode_utf8(bytes)?,
                "Z",
            ))),
            other => fallback_cell(other),
        },
        CanonicalType::Json => match value {
            Value::Bytes(bytes) => Ok(CellValue::JsonRaw(decode_utf8(bytes)?)),
            other => fallback_cell(other),
        },
        CanonicalType::Binary => match value {
            Value::Bytes(bytes) => Ok(CellValue::Bytes(bytes)),
            other => fallback_cell(other),
        },
        CanonicalType::Text
        | CanonicalType::Uuid
        | CanonicalType::Boolean
        | CanonicalType::Array
        | CanonicalType::Unknown => fallback_cell(value),
    }
}

fn fallback_cell(value: Value) -> Result<CellValue, ConnectorError> {
    match value {
        Value::NULL => Ok(CellValue::Null),
        Value::Bytes(bytes) => match String::from_utf8(bytes) {
            Ok(s) => Ok(CellValue::Text(s)),
            Err(err) => Ok(CellValue::Bytes(err.into_bytes())),
        },
        Value::Int(i) => Ok(CellValue::Int64(i)),
        Value::UInt(u) => Ok(CellValue::Uint64(u)),
        Value::Float(f) => Ok(CellValue::Float64(widen_float(f))),
        Value::Double(d) => Ok(CellValue::Float64(d)),
        Value::Date(y, m, d, 0, 0, 0, 0) => Ok(CellValue::Date(format_date(y, m, d))),
        Value::Date(y, m, d, h, min, s, micros) => Ok(CellValue::Timestamp(format_datetime(
            y, m, d, h, min, s, micros,
        ))),
        Value::Time(neg, days, hours, mins, secs, micros) => Ok(CellValue::Time(format_time(
            neg, days, hours, mins, secs, micros,
        ))),
    }
}

pub fn param_to_mysql(param: &QueryParam) -> Result<Value, ConnectorError> {
    match param {
        QueryParam::Null => Ok(Value::NULL),
        QueryParam::Boolean(b) => Ok(Value::Int(i64::from(*b))),
        QueryParam::Int64(i) => Ok(Value::Int(*i)),
        QueryParam::Float64(f) => {
            if !f.is_finite() {
                return Err(ConnectorError::invalid_config(
                    "non-finite floating-point parameters are not supported",
                ));
            }
            Ok(Value::Double(*f))
        }
        QueryParam::Decimal(s) | QueryParam::Text(s) | QueryParam::Timestamp(s) => {
            Ok(Value::Bytes(s.as_bytes().to_vec()))
        }
        QueryParam::Date(d) => Ok(Value::Bytes(d.to_string().into_bytes())),
        QueryParam::Bytes(b) => Ok(Value::Bytes(b.clone())),
    }
}
