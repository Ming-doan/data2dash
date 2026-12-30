//! Rows of converted tables: a page of one, or the answer to a query.
//!
//! Both query streaming and table previews share one type-resolution path and one streaming
//! Arrow-to-JSON encoder so every type has the same exact representation without building
//! intermediate JSON value trees in memory.

use std::io::Write;

use base64::{Engine as _, prelude::BASE64_STANDARD};
use data2dash_protocol::{
    files::FileErrorCode,
    preview::SOURCE_VALUE_BYTES,
    sources::{CanonicalType, ErrorPosition},
    worker::{ColumnInfo, Param, QueryErrorKind, StreamEnd, StreamHeader, TableFile},
};
use duckdb::{
    Connection, Statement,
    arrow::{
        array::{
            Array, ArrayRef, BinaryArray, BinaryViewArray, BooleanArray, Date32Array, Date64Array,
            Decimal32Array, Decimal64Array, Decimal128Array, Decimal256Array, DictionaryArray,
            FixedSizeBinaryArray, FixedSizeListArray, Float16Array, Float32Array, Float64Array,
            Int8Array, Int16Array, Int32Array, Int64Array, LargeBinaryArray, LargeListArray,
            LargeStringArray, ListArray, MapArray, StringArray, StringViewArray, StructArray,
            Time32MillisecondArray, Time32SecondArray, Time64MicrosecondArray,
            Time64NanosecondArray, TimestampMicrosecondArray, TimestampMillisecondArray,
            TimestampNanosecondArray, TimestampSecondArray, UInt8Array, UInt16Array, UInt32Array,
            UInt64Array,
        },
        datatypes::{
            DataType, Int8Type, Int16Type, Int32Type, Int64Type, TimeUnit, UInt8Type, UInt16Type,
            UInt32Type, UInt64Type,
        },
    },
    core::{LogicalTypeHandle, LogicalTypeId},
    params_from_iter,
    types::{Decimal as DuckDecimal, TimeUnit as DuckTimeUnit, Value},
};
use serde::Deserialize;
use time::{
    OffsetDateTime, PrimitiveDateTime,
    format_description::well_known::{Iso8601, Rfc3339},
};

use crate::{
    engine::{identifier, path_literal},
    error::{JobError, Result},
    stream::{BoundedLineWriter, RowWriteError, write_control_line},
};

const MAX_NESTING_DEPTH: usize = 32;
const NANOS_PER_SEC: i128 = 1_000_000_000;
const NANOS_PER_DAY: i128 = 86_400 * NANOS_PER_SEC;
/// Unix epoch (1970-01-01) expressed as days since 0000-03-01 in Howard Hinnant's algorithm.
const UNIX_TO_CIVIL_OFFSET: i64 = 719_468;

pub fn stream_page(
    connection: &Connection,
    table: &TableFile,
    offset: u64,
    limit: u32,
    sort: &[(String, bool)],
    short: bool,
    out: &mut dyn Write,
) -> std::io::Result<()> {
    let order: Vec<String> = sort
        .iter()
        .map(|(column, descending)| {
            let direction = if *descending { "DESC" } else { "ASC" };
            format!("{} {direction} NULLS LAST", identifier(column))
        })
        .collect();
    let order = if order.is_empty() {
        String::new()
    } else {
        format!("ORDER BY {}", order.join(", "))
    };
    let sql = format!(
        "SELECT * FROM read_parquet({}) {order} LIMIT {limit} OFFSET {offset}",
        path_literal(&table.path)
    );
    // Far enough to see that the cell of a long value has to be cut.
    let cell_bytes = if short {
        SOURCE_VALUE_BYTES
    } else {
        usize::MAX
    };
    match prepare_and_stream_sql(connection, &sql, &[], cell_bytes, out) {
        Ok(Some(io_err)) => Err(io_err),
        Ok(None) => Ok(()),
        Err(JobError::File(error)) => write_control_line(out, &StreamEnd::FileError { error }),
        Err(JobError::Query {
            kind,
            message,
            position,
        }) => write_control_line(
            out,
            &StreamEnd::QueryError {
                kind,
                message,
                position,
            },
        ),
    }
}

pub fn stream_query(
    connection: &Connection,
    tables: &[TableFile],
    sql: &str,
    params: &[Param],
    out: &mut dyn Write,
) -> std::io::Result<()> {
    match prepare_and_stream(connection, tables, sql, params, out) {
        Ok(Some(io_err)) => Err(io_err),
        Ok(None) => Ok(()),
        Err(JobError::File(error)) => write_control_line(out, &StreamEnd::FileError { error }),
        Err(JobError::Query {
            kind,
            message,
            position,
        }) => write_control_line(
            out,
            &StreamEnd::QueryError {
                kind,
                message,
                position,
            },
        ),
    }
}

fn prepare_views(connection: &Connection, tables: &[TableFile]) -> Result<()> {
    for table in tables {
        connection.execute_batch(&format!(
            "CREATE VIEW {} AS SELECT * FROM read_parquet({})",
            identifier(&table.name),
            path_literal(&table.path)
        ))?;
    }
    Ok(())
}

fn convert_params(params: &[Param]) -> Result<Vec<Value>> {
    const UNIX_EPOCH_JULIAN: i32 = 2_440_588;
    params
        .iter()
        .map(|param| match param {
            Param::Null => Ok(Value::Null),
            Param::Boolean(value) => Ok(Value::Boolean(*value)),
            Param::Int64(value) => Ok(Value::BigInt(*value)),
            Param::Float64(value) => Ok(Value::Double(*value)),
            Param::Decimal(value) => {
                parse_duckdb_decimal(value)
                    .map(Value::Decimal)
                    .ok_or_else(|| JobError::Query {
                        kind: QueryErrorKind::Value,
                        message: "decimal parameter exceeds DuckDB 38-digit precision".to_owned(),
                        position: None,
                    })
            }
            Param::Text(value) => Ok(Value::Text(value.clone())),
            Param::Date(date) => Ok(Value::Date32(date.to_julian_day() - UNIX_EPOCH_JULIAN)),
            Param::Timestamp(value) => parse_duckdb_timestamp_micros(value)
                .map(|us| Value::Timestamp(DuckTimeUnit::Microsecond, us))
                .ok_or_else(|| JobError::Query {
                    kind: QueryErrorKind::Value,
                    message: "timestamp parameter has invalid format".to_owned(),
                    position: None,
                }),
            Param::Bytes(value) => Ok(Value::Blob(value.clone())),
        })
        .collect()
}

fn parse_duckdb_decimal(raw: &str) -> Option<DuckDecimal> {
    let s = raw.trim();
    let (neg, rest) = if let Some(r) = s.strip_prefix('-') {
        (true, r)
    } else if let Some(r) = s.strip_prefix('+') {
        (false, r)
    } else {
        (false, s)
    };
    let (int_part, frac_part) = rest.split_once('.').unwrap_or((rest, ""));
    if (int_part.is_empty() && frac_part.is_empty())
        || !int_part.bytes().all(|b| b.is_ascii_digit())
        || (rest.contains('.') && frac_part.is_empty())
        || !frac_part.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let int_trimmed = int_part.trim_start_matches('0');
    let frac_trimmed = frac_part.trim_end_matches('0');
    let scale = u8::try_from(frac_trimmed.len()).ok()?;
    let digits_len = int_trimmed.len() + frac_trimmed.len();
    let width = u8::try_from(digits_len.max(frac_trimmed.len()).max(1)).ok()?;
    if width > 38 {
        return None;
    }
    let mut combined = String::with_capacity(digits_len);
    combined.push_str(int_trimmed);
    combined.push_str(frac_trimmed);
    let unsigned_val: i128 = if combined.is_empty() {
        0
    } else {
        combined.parse().ok()?
    };
    let val = if neg { -unsigned_val } else { unsigned_val };
    DuckDecimal::new(width, scale, val).ok()
}

fn parse_duckdb_timestamp_micros(raw: &str) -> Option<i64> {
    let s = raw.trim();
    let normalized = if let Some((d_str, t_str)) = s.split_once(' ') {
        format!("{d_str}T{t_str}")
    } else {
        s.to_owned()
    };
    let has_offset = normalized
        .split_once(['T', 't'])
        .is_some_and(|(_, t)| t.contains(['Z', 'z', '+', '-']));
    if has_offset {
        let odt = OffsetDateTime::parse(&normalized, &Rfc3339).ok()?;
        i64::try_from(odt.unix_timestamp_nanos() / 1_000).ok()
    } else {
        let pdt = PrimitiveDateTime::parse(&normalized, &Iso8601::DATE_TIME).ok()?;
        i64::try_from(pdt.assume_utc().unix_timestamp_nanos() / 1_000).ok()
    }
}

fn unsupported_type_error(message: impl Into<String>) -> JobError {
    JobError::Query {
        kind: QueryErrorKind::Unsupported,
        message: message.into(),
        position: None,
    }
}

/// Rewrites any DuckDB expression whose type (or nested child type) does not have a lossless
/// Arrow representation into an equivalent expression with exact VARCHAR leaf casts while
/// preserving containers (`LIST`, `ARRAY`, `STRUCT`, `MAP`), NULLs, and struct field order.
fn rewrite_expr(expr: &str, ty: &LogicalTypeHandle, depth: usize) -> Result<Option<String>> {
    if depth >= MAX_NESTING_DEPTH {
        return Err(unsupported_type_error(
            "nested column type exceeds maximum depth",
        ));
    }
    match ty.id() {
        LogicalTypeId::Bit
        | LogicalTypeId::TimeTZ
        | LogicalTypeId::Interval
        | LogicalTypeId::UHugeint
        | LogicalTypeId::Hugeint
        | LogicalTypeId::Uuid
        | LogicalTypeId::Bignum
        | LogicalTypeId::Union
        | LogicalTypeId::Geometry => Ok(Some(format!("CAST({expr} AS VARCHAR)"))),
        LogicalTypeId::Variant
        | LogicalTypeId::Unsupported
        | LogicalTypeId::Invalid
        | LogicalTypeId::Any => Err(unsupported_type_error(
            "column type has no exact representation",
        )),
        LogicalTypeId::List | LogicalTypeId::Array => {
            if ty.num_children() == 0 {
                return Err(unsupported_type_error(
                    "list column type has no element type",
                ));
            }
            let var = format!("_d2d_e{depth}");
            let child = ty.child(0);
            if let Some(inner) = rewrite_expr(&var, &child, depth + 1)? {
                Ok(Some(format!(
                    "list_transform({expr}, lambda {var}: {inner})"
                )))
            } else {
                Ok(None)
            }
        }
        LogicalTypeId::Struct => {
            let n = ty.num_children();
            let mut any_rewrite = false;
            let mut unnamed = false;
            let mut fields = Vec::with_capacity(n);
            for idx in 0..n {
                let name = ty.child_name(idx);
                if name.is_empty() {
                    unnamed = true;
                }
                let child_ty = ty.child(idx);
                let access = format!("struct_extract_at({expr}, {})", idx + 1);
                let rewritten = rewrite_expr(&access, &child_ty, depth + 1)?;
                if rewritten.is_some() {
                    any_rewrite = true;
                }
                fields.push((name, rewritten.unwrap_or(access)));
            }
            if !any_rewrite {
                return Ok(None);
            }
            if unnamed {
                let args: Vec<&str> = fields.iter().map(|(_, e)| e.as_str()).collect();
                Ok(Some(format!(
                    "CASE WHEN {expr} IS NULL THEN NULL ELSE row({}) END",
                    args.join(", ")
                )))
            } else {
                let args: Vec<String> = fields
                    .iter()
                    .map(|(name, e)| format!("{} := {e}", identifier(name)))
                    .collect();
                Ok(Some(format!(
                    "CASE WHEN {expr} IS NULL THEN NULL ELSE struct_pack({}) END",
                    args.join(", ")
                )))
            }
        }
        LogicalTypeId::Map => {
            if ty.num_children() < 2 {
                return Err(unsupported_type_error(
                    "map column type is missing key or value type",
                ));
            }
            let var = format!("_d2d_m{depth}");
            let key_ty = ty.child(0);
            let val_ty = ty.child(1);
            let key_access = format!("{var}.\"key\"");
            let val_access = format!("{var}.\"value\"");
            let key_rw = rewrite_expr(&key_access, &key_ty, depth + 1)?;
            let val_rw = rewrite_expr(&val_access, &val_ty, depth + 1)?;
            if key_rw.is_none() && val_rw.is_none() {
                return Ok(None);
            }
            let key_expr = key_rw.unwrap_or(key_access);
            let val_expr = val_rw.unwrap_or(val_access);
            Ok(Some(format!(
                "CASE WHEN {expr} IS NULL THEN NULL ELSE \
                 map_from_entries(list_transform(map_entries({expr}), \
                 lambda {var}: struct_pack(\"key\" := {key_expr}, \"value\" := {val_expr}))) END"
            )))
        }
        _ => Ok(None),
    }
}

fn column_info_override(name: String, ty: &LogicalTypeHandle) -> Option<ColumnInfo> {
    let (data_type, canonical_type) = match ty.id() {
        LogicalTypeId::Bit => ("BIT", CanonicalType::Text),
        LogicalTypeId::TimeTZ => ("TIMETZ", CanonicalType::Time),
        LogicalTypeId::Interval => ("INTERVAL", CanonicalType::Unknown),
        LogicalTypeId::Hugeint => ("HUGEINT", CanonicalType::Decimal),
        LogicalTypeId::UHugeint => ("UHUGEINT", CanonicalType::Decimal),
        LogicalTypeId::Uuid => ("UUID", CanonicalType::Uuid),
        LogicalTypeId::Bignum => ("BIGNUM", CanonicalType::Decimal),
        LogicalTypeId::Union => ("UNION", CanonicalType::Unknown),
        LogicalTypeId::Variant => ("VARIANT", CanonicalType::Unknown),
        LogicalTypeId::Geometry => ("GEOMETRY", CanonicalType::Unknown),
        LogicalTypeId::Enum => ("ENUM", CanonicalType::Text),
        LogicalTypeId::Varchar if ty.get_alias().as_deref() == Some("JSON") => {
            ("JSON", CanonicalType::Json)
        }
        _ => return None,
    };
    Some(ColumnInfo {
        name,
        data_type: data_type.to_owned(),
        canonical_type,
    })
}

fn probe_real_column_names(
    connection: &Connection,
    inner: &str,
    params: &[Value],
) -> Option<Vec<String>> {
    let describe_sql = format!("DESCRIBE {inner}");
    let mut stmt = connection.prepare(&describe_sql).ok()?;
    let mut rows = stmt.query(params_from_iter(params.iter().cloned())).ok()?;
    let mut names = Vec::new();
    while let Ok(Some(row)) = rows.next() {
        names.push(row.get::<_, String>(0).ok()?);
    }
    Some(names)
}

fn apply_column_metadata(
    columns: &mut [ColumnInfo],
    restored_names: Option<Vec<String>>,
    overrides: Option<Vec<Option<ColumnInfo>>>,
) {
    if let Some(names) = restored_names {
        for (col, name) in columns.iter_mut().zip(names) {
            col.name = name;
        }
    }
    if let Some(ov) = overrides {
        for (col, replacement) in columns.iter_mut().zip(ov) {
            if let Some(rep) = replacement {
                *col = rep;
            }
        }
    }
}

struct PreparedQuery<'conn> {
    stmt: Statement<'conn>,
    restored_names: Option<Vec<String>>,
    overrides: Option<Vec<Option<ColumnInfo>>>,
}

/// Validates `sql`, inspects logical types (including nested lists, structs, maps, unions, and
/// enums), and wraps projections only when lossless VARCHAR leaf casts are required.
fn prepare_typed_query<'conn>(
    connection: &'conn Connection,
    sql: &str,
    params: &[Value],
) -> Result<PreparedQuery<'conn>> {
    // Validate the unwrapped query first so prepare/binder error positions align cleanly.
    let statement = connection.prepare(sql).map_err(|err| refused(sql, err))?;

    let inner = sql.trim().trim_end_matches(';');
    let real_names = probe_real_column_names(connection, inner, params);
    let probe_sql = format!("SELECT * FROM ({inner}\n) AS _d2d_probe LIMIT 0");

    let mut wrapped_sql: Option<String> = None;
    let mut restored_names: Option<Vec<String>> = None;
    let mut overrides: Option<Vec<Option<ColumnInfo>>> = None;

    if let Ok(mut probe_stmt) = connection.prepare(&probe_sql) {
        let probe_rows = match probe_stmt.query(params_from_iter(params.iter().cloned())) {
            Ok(rows) => Some(rows),
            Err(duckdb::Error::FromSqlConversionFailure(_, _, _)) => {
                return Err(unsupported_type_error(
                    "column type has no exact representation",
                ));
            }
            Err(_) => None,
        };
        if let Some(probe_rows) = probe_rows
            && let Some(exec) = probe_rows.as_ref()
        {
            let count = exec.column_count();
            let real_names = real_names.filter(|names| names.len() == count);
            let mut any_cast = false;
            let mut any_override = false;
            let mut aliases = Vec::with_capacity(count);
            let mut projections = Vec::with_capacity(count);
            let mut column_names = Vec::with_capacity(count);
            let mut col_overrides = Vec::with_capacity(count);

            for i in 0..count {
                let logical_ty = exec.column_logical_type(i);
                let col_name = real_names
                    .as_ref()
                    .map(|names| names[i].clone())
                    .unwrap_or_else(|| {
                        exec.column_name(i)
                            .cloned()
                            .unwrap_or_else(|_| format!("column_{i}"))
                    });
                let alias = format!("c{i}");
                aliases.push(alias.clone());
                column_names.push(col_name.clone());

                let ov = column_info_override(col_name, &logical_ty);
                if ov.is_some() {
                    any_override = true;
                }
                col_overrides.push(ov);

                if let Some(rewritten) = rewrite_expr(&alias, &logical_ty, 0)? {
                    any_cast = true;
                    projections.push(rewritten);
                } else {
                    projections.push(alias);
                }
            }

            if any_cast {
                wrapped_sql = Some(format!(
                    "SELECT {} FROM ({inner}\n) AS _d2d_q({})",
                    projections.join(", "),
                    aliases.join(", ")
                ));
                restored_names = Some(column_names);
                overrides = Some(col_overrides);
            } else if any_override {
                overrides = Some(col_overrides);
            }
        }
    }

    let stmt = match wrapped_sql {
        Some(sql_wrapped) => {
            drop(statement);
            connection
                .prepare(&sql_wrapped)
                .map_err(|err| refused(sql, err))?
        }
        None => statement,
    };

    Ok(PreparedQuery {
        stmt,
        restored_names,
        overrides,
    })
}

fn prepare_and_stream(
    connection: &Connection,
    tables: &[TableFile],
    sql: &str,
    params: &[Param],
    out: &mut dyn Write,
) -> Result<Option<std::io::Error>> {
    prepare_views(connection, tables)?;
    let params = convert_params(params)?;
    prepare_and_stream_sql(connection, sql, &params, usize::MAX, out)
}

fn prepare_and_stream_sql(
    connection: &Connection,
    sql: &str,
    params: &[Value],
    cell_bytes: usize,
    out: &mut dyn Write,
) -> Result<Option<std::io::Error>> {
    let mut prepared = prepare_typed_query(connection, sql, params)?;

    let batches = prepared
        .stmt
        .stream_arrow(params_from_iter(params.iter().cloned()))
        .map_err(|err| refused(sql, err))?;
    let mut columns = columns_from_schema(&batches.get_schema());
    apply_column_metadata(&mut columns, prepared.restored_names, prepared.overrides);

    if let Err(err) = write_control_line(
        out,
        &StreamHeader {
            columns,
            row_estimate: None,
        },
    ) {
        return Ok(Some(err));
    }

    let mut line_writer = BoundedLineWriter::new();
    for batch in batches {
        let batch = batch.map_err(|err| refused(sql, err))?;
        for row in 0..batch.num_rows() {
            match line_writer.write_line_with(out, |buf| {
                write_arrow_row(batch.columns(), row, cell_bytes, buf)
            }) {
                Ok(()) => {}
                Err(RowWriteError::RowTooLarge) => {
                    if let Err(io_err) = write_control_line(
                        out,
                        &StreamEnd::QueryError {
                            kind: QueryErrorKind::RowTooLarge,
                            message: "a single row exceeded the size limit".to_owned(),
                            position: None,
                        },
                    ) {
                        return Ok(Some(io_err));
                    }
                    return Ok(None);
                }
                Err(RowWriteError::Unsupported(message)) => {
                    if let Err(io_err) = write_control_line(
                        out,
                        &StreamEnd::QueryError {
                            kind: QueryErrorKind::Unsupported,
                            message,
                            position: None,
                        },
                    ) {
                        return Ok(Some(io_err));
                    }
                    return Ok(None);
                }
                Err(RowWriteError::Io(io_err)) => return Ok(Some(io_err)),
            }
        }
    }
    if let Err(io_err) = write_control_line(out, &StreamEnd::Ok {}) {
        return Ok(Some(io_err));
    }
    Ok(None)
}

/// Sink for streaming JSON bytes into a bounded row buffer without intermediate value trees.
trait JsonSink {
    fn push_bytes(&mut self, bytes: &[u8]) -> std::result::Result<(), RowWriteError>;
    fn push_byte(&mut self, byte: u8) -> std::result::Result<(), RowWriteError> {
        self.push_bytes(&[byte])
    }
}

impl JsonSink for BoundedLineWriter {
    fn push_bytes(&mut self, bytes: &[u8]) -> std::result::Result<(), RowWriteError> {
        BoundedLineWriter::push_bytes(self, bytes)
    }

    fn push_byte(&mut self, byte: u8) -> std::result::Result<(), RowWriteError> {
        BoundedLineWriter::push_byte(self, byte)
    }
}

/// Streams raw JSON text directly into an enclosing JSON string literal, escaping characters on
/// the fly so nested `STRUCT`/`MAP` values never allocate a temporary `String` or `Value` tree.
struct EscapingJsonWriter<'a> {
    inner: &'a mut dyn JsonSink,
}

impl JsonSink for EscapingJsonWriter<'_> {
    fn push_bytes(&mut self, bytes: &[u8]) -> std::result::Result<(), RowWriteError> {
        let mut start = 0usize;
        for (idx, &b) in bytes.iter().enumerate() {
            let escaped: &[u8] = match b {
                b'"' => b"\\\"",
                b'\\' => b"\\\\",
                0x08 => b"\\b",
                0x0c => b"\\f",
                b'\n' => b"\\n",
                b'\r' => b"\\r",
                b'\t' => b"\\t",
                c if c < 0x20 => {
                    if start < idx {
                        self.inner.push_bytes(&bytes[start..idx])?;
                    }
                    let hex = [
                        b'\\',
                        b'u',
                        b'0',
                        b'0',
                        hex_nibble(c >> 4),
                        hex_nibble(c & 0x0f),
                    ];
                    self.inner.push_bytes(&hex)?;
                    start = idx + 1;
                    continue;
                }
                _ => continue,
            };
            if start < idx {
                self.inner.push_bytes(&bytes[start..idx])?;
            }
            self.inner.push_bytes(escaped)?;
            start = idx + 1;
        }
        if start < bytes.len() {
            self.inner.push_bytes(&bytes[start..])?;
        }
        Ok(())
    }
}

const fn hex_nibble(n: u8) -> u8 {
    match n {
        0..=9 => b'0' + n,
        _ => b'a' + (n - 10),
    }
}

fn write_json_str(s: &str, out: &mut dyn JsonSink) -> std::result::Result<(), RowWriteError> {
    out.push_byte(b'"')?;
    let mut esc = EscapingJsonWriter { inner: out };
    esc.push_bytes(s.as_bytes())?;
    out.push_byte(b'"')
}

fn write_base64_json_str(
    bytes: &[u8],
    out: &mut dyn JsonSink,
) -> std::result::Result<(), RowWriteError> {
    out.push_byte(b'"')?;
    let mut chunk_out = [0u8; 4096];
    // 3072 input bytes encode to exactly 4096 base64 bytes with no intermediate padding.
    for chunk in bytes.chunks(3072) {
        let written = BASE64_STANDARD
            .encode_slice(chunk, &mut chunk_out)
            .map_err(|_| RowWriteError::Unsupported("base64 encoding failed".to_owned()))?;
        out.push_bytes(&chunk_out[..written])?;
    }
    out.push_byte(b'"')
}

/// `cell_bytes` shortens a text or bytes value of a column, not one inside a list or a struct.
fn write_arrow_row(
    columns: &[ArrayRef],
    row: usize,
    cell_bytes: usize,
    out: &mut dyn JsonSink,
) -> std::result::Result<(), RowWriteError> {
    out.push_byte(b'[')?;
    for (idx, column) in columns.iter().enumerate() {
        if idx > 0 {
            out.push_byte(b',')?;
        }
        if !write_short_cell(column.as_ref(), row, cell_bytes, out)? {
            write_arrow_cell(column.as_ref(), row, 0, false, out)?;
        }
    }
    out.push_byte(b']')
}

/// Writes the start of a value that is longer than `limit` bytes, and tells whether it did.
fn write_short_cell(
    array: &dyn Array,
    row: usize,
    limit: usize,
    out: &mut dyn JsonSink,
) -> std::result::Result<bool, RowWriteError> {
    if array.is_null(row) {
        return Ok(false);
    }
    let text = |value: &str, out: &mut dyn JsonSink| {
        let long = value.len() > limit;
        if long {
            write_json_str(&value[..value.floor_char_boundary(limit)], out)?;
        }
        Ok(long)
    };
    let bytes = |value: &[u8], out: &mut dyn JsonSink| {
        let long = value.len() > limit;
        if long {
            write_base64_json_str(&value[..limit], out)?;
        }
        Ok(long)
    };
    match array.data_type() {
        DataType::Utf8 => text(downcast::<StringArray>(array)?.value(row), out),
        DataType::LargeUtf8 => text(downcast::<LargeStringArray>(array)?.value(row), out),
        DataType::Utf8View => text(downcast::<StringViewArray>(array)?.value(row), out),
        DataType::Binary => bytes(downcast::<BinaryArray>(array)?.value(row), out),
        DataType::LargeBinary => bytes(downcast::<LargeBinaryArray>(array)?.value(row), out),
        DataType::FixedSizeBinary(_) => {
            bytes(downcast::<FixedSizeBinaryArray>(array)?.value(row), out)
        }
        DataType::BinaryView => bytes(downcast::<BinaryViewArray>(array)?.value(row), out),
        _ => Ok(false),
    }
}

fn downcast<T: 'static>(array: &dyn Array) -> std::result::Result<&T, RowWriteError> {
    array
        .as_any()
        .downcast_ref::<T>()
        .ok_or_else(|| RowWriteError::Unsupported("unexpected Arrow array backing type".to_owned()))
}

fn write_int_cell(
    val: i64,
    in_object: bool,
    out: &mut dyn JsonSink,
) -> std::result::Result<(), RowWriteError> {
    let mut buf = [0u8; 32];
    let mut cursor = &mut buf[..];
    if in_object {
        let _ = write!(cursor, "{val}");
    } else {
        let _ = write!(cursor, "\"{val}\"");
    }
    let written = 32 - cursor.len();
    out.push_bytes(&buf[..written])
}

fn write_uint_cell(
    val: u64,
    in_object: bool,
    out: &mut dyn JsonSink,
) -> std::result::Result<(), RowWriteError> {
    let mut buf = [0u8; 32];
    let mut cursor = &mut buf[..];
    if in_object {
        let _ = write!(cursor, "{val}");
    } else {
        let _ = write!(cursor, "\"{val}\"");
    }
    let written = 32 - cursor.len();
    out.push_bytes(&buf[..written])
}

fn write_float_cell(value: f64, out: &mut dyn JsonSink) -> std::result::Result<(), RowWriteError> {
    if value.is_nan() {
        out.push_bytes(b"\"NaN\"")
    } else if value == f64::INFINITY {
        out.push_bytes(b"\"Infinity\"")
    } else if value == f64::NEG_INFINITY {
        out.push_bytes(b"\"-Infinity\"")
    } else {
        let normalized = if value == 0.0 { 0.0 } else { value };
        let num = serde_json::Number::from_f64(normalized)
            .ok_or_else(|| RowWriteError::Unsupported("invalid floating-point value".to_owned()))?;
        let text = num.to_string();
        out.push_bytes(text.as_bytes())
    }
}

fn write_arrow_list(
    values: &dyn Array,
    depth: usize,
    in_object: bool,
    out: &mut dyn JsonSink,
) -> std::result::Result<(), RowWriteError> {
    out.push_byte(b'[')?;
    for idx in 0..values.len() {
        if idx > 0 {
            out.push_byte(b',')?;
        }
        write_arrow_cell(values, idx, depth + 1, in_object, out)?;
    }
    out.push_byte(b']')
}

fn write_arrow_struct_object(
    st: &StructArray,
    row: usize,
    depth: usize,
    out: &mut dyn JsonSink,
) -> std::result::Result<(), RowWriteError> {
    if depth >= MAX_NESTING_DEPTH {
        return Err(RowWriteError::Unsupported(
            "nested struct exceeds maximum depth".to_owned(),
        ));
    }
    out.push_byte(b'{')?;
    // Iterate in Arrow schema order so keys keep the exact order of the query.
    for (idx, (field, col)) in st.fields().iter().zip(st.columns()).enumerate() {
        if idx > 0 {
            out.push_byte(b',')?;
        }
        write_json_str(field.name(), out)?;
        out.push_byte(b':')?;
        write_arrow_cell(col.as_ref(), row, depth + 1, true, out)?;
    }
    out.push_byte(b'}')
}

fn write_arrow_map_key(
    keys: &dyn Array,
    idx: usize,
    depth: usize,
    out: &mut dyn JsonSink,
) -> std::result::Result<(), RowWriteError> {
    if keys.is_null(idx) {
        return write_json_str("null", out);
    }
    match keys.data_type() {
        DataType::Utf8 => write_json_str(downcast::<StringArray>(keys)?.value(idx), out),
        DataType::LargeUtf8 => write_json_str(downcast::<LargeStringArray>(keys)?.value(idx), out),
        DataType::Utf8View => write_json_str(downcast::<StringViewArray>(keys)?.value(idx), out),
        DataType::Dictionary(key_ty, _) => {
            let (values, target) = dictionary_target(keys, key_ty, idx)?;
            write_arrow_map_key(values, target, depth + 1, out)
        }
        _ => {
            // Stream scalar key JSON directly into a string key without allocating a Value tree.
            out.push_byte(b'"')?;
            let mut key_buf = KeyTextWriter { inner: out };
            write_arrow_cell(keys, idx, depth + 1, true, &mut key_buf)?;
            out.push_byte(b'"')
        }
    }
}

/// Streams a non-string map key's JSON representation as an escaped JSON string body, stripping
/// surrounding quotes if the scalar itself emitted a JSON string (e.g. dates or decimals).
struct KeyTextWriter<'a> {
    inner: &'a mut dyn JsonSink,
}

impl JsonSink for KeyTextWriter<'_> {
    fn push_bytes(&mut self, bytes: &[u8]) -> std::result::Result<(), RowWriteError> {
        let mut esc = EscapingJsonWriter { inner: self.inner };
        esc.push_bytes(bytes)
    }
}

fn write_arrow_map_object(
    entries: &StructArray,
    depth: usize,
    out: &mut dyn JsonSink,
) -> std::result::Result<(), RowWriteError> {
    if depth >= MAX_NESTING_DEPTH {
        return Err(RowWriteError::Unsupported(
            "nested map exceeds maximum depth".to_owned(),
        ));
    }
    if entries.num_columns() < 2 {
        return Err(RowWriteError::Unsupported(
            "map column has fewer than two entry fields".to_owned(),
        ));
    }
    let keys = entries.column(0).as_ref();
    let vals = entries.column(1).as_ref();
    out.push_byte(b'{')?;
    for idx in 0..entries.len() {
        if idx > 0 {
            out.push_byte(b',')?;
        }
        match keys.data_type() {
            DataType::Utf8
            | DataType::LargeUtf8
            | DataType::Utf8View
            | DataType::Dictionary(..) => {
                write_arrow_map_key(keys, idx, depth, out)?;
            }
            DataType::Date32
            | DataType::Date64
            | DataType::Time32(_)
            | DataType::Time64(_)
            | DataType::Timestamp(..)
            | DataType::Decimal32(..)
            | DataType::Decimal64(..)
            | DataType::Decimal128(..)
            | DataType::Decimal256(..)
            | DataType::Binary
            | DataType::LargeBinary
            | DataType::FixedSizeBinary(_)
            | DataType::BinaryView => {
                // These scalar types already emit a quoted JSON string.
                write_arrow_cell(keys, idx, depth + 1, true, out)?;
            }
            _ => {
                write_arrow_map_key(keys, idx, depth, out)?;
            }
        }
        out.push_byte(b':')?;
        write_arrow_cell(vals, idx, depth + 1, true, out)?;
    }
    out.push_byte(b'}')
}

fn write_arrow_cell(
    array: &dyn Array,
    row: usize,
    depth: usize,
    in_object: bool,
    out: &mut dyn JsonSink,
) -> std::result::Result<(), RowWriteError> {
    if array.is_null(row) {
        return out.push_bytes(b"null");
    }
    if depth >= MAX_NESTING_DEPTH {
        return Err(RowWriteError::Unsupported(
            "nested value exceeds maximum depth".to_owned(),
        ));
    }

    match array.data_type() {
        DataType::Null => out.push_bytes(b"null"),
        DataType::Boolean => {
            let v = downcast::<BooleanArray>(array)?.value(row);
            out.push_bytes(if v { b"true" } else { b"false" })
        }
        DataType::Int8 => write_int_cell(
            i64::from(downcast::<Int8Array>(array)?.value(row)),
            in_object,
            out,
        ),
        DataType::Int16 => write_int_cell(
            i64::from(downcast::<Int16Array>(array)?.value(row)),
            in_object,
            out,
        ),
        DataType::Int32 => write_int_cell(
            i64::from(downcast::<Int32Array>(array)?.value(row)),
            in_object,
            out,
        ),
        DataType::Int64 => {
            write_int_cell(downcast::<Int64Array>(array)?.value(row), in_object, out)
        }
        DataType::UInt8 => write_uint_cell(
            u64::from(downcast::<UInt8Array>(array)?.value(row)),
            in_object,
            out,
        ),
        DataType::UInt16 => write_uint_cell(
            u64::from(downcast::<UInt16Array>(array)?.value(row)),
            in_object,
            out,
        ),
        DataType::UInt32 => write_uint_cell(
            u64::from(downcast::<UInt32Array>(array)?.value(row)),
            in_object,
            out,
        ),
        DataType::UInt64 => {
            write_uint_cell(downcast::<UInt64Array>(array)?.value(row), in_object, out)
        }
        DataType::Float16 => {
            let v = f64::from(f32::from(downcast::<Float16Array>(array)?.value(row)));
            write_float_cell(v, out)
        }
        DataType::Float32 => {
            let v = widen_float(downcast::<Float32Array>(array)?.value(row));
            write_float_cell(v, out)
        }
        DataType::Float64 => write_float_cell(downcast::<Float64Array>(array)?.value(row), out),
        DataType::Decimal32(..) => write_json_str(
            &downcast::<Decimal32Array>(array)?.value_as_string(row),
            out,
        ),
        DataType::Decimal64(..) => write_json_str(
            &downcast::<Decimal64Array>(array)?.value_as_string(row),
            out,
        ),
        DataType::Decimal128(..) => write_json_str(
            &downcast::<Decimal128Array>(array)?.value_as_string(row),
            out,
        ),
        DataType::Decimal256(..) => write_json_str(
            &downcast::<Decimal256Array>(array)?.value_as_string(row),
            out,
        ),
        DataType::Utf8 => write_json_str(downcast::<StringArray>(array)?.value(row), out),
        DataType::LargeUtf8 => write_json_str(downcast::<LargeStringArray>(array)?.value(row), out),
        DataType::Utf8View => write_json_str(downcast::<StringViewArray>(array)?.value(row), out),
        DataType::Binary => write_base64_json_str(downcast::<BinaryArray>(array)?.value(row), out),
        DataType::LargeBinary => {
            write_base64_json_str(downcast::<LargeBinaryArray>(array)?.value(row), out)
        }
        DataType::FixedSizeBinary(_) => {
            write_base64_json_str(downcast::<FixedSizeBinaryArray>(array)?.value(row), out)
        }
        DataType::BinaryView => {
            write_base64_json_str(downcast::<BinaryViewArray>(array)?.value(row), out)
        }
        DataType::Date32 => {
            let days = downcast::<Date32Array>(array)?.value(row);
            write_json_str(&format_duckdb_date32(days), out)
        }
        DataType::Date64 => {
            let ms = downcast::<Date64Array>(array)?.value(row);
            write_json_str(&format_duckdb_date64(ms), out)
        }
        DataType::Time32(TimeUnit::Second) => {
            let s = i128::from(downcast::<Time32SecondArray>(array)?.value(row));
            write_json_str(&format_nanos_time(s * NANOS_PER_SEC), out)
        }
        DataType::Time32(TimeUnit::Millisecond) => {
            let ms = i128::from(downcast::<Time32MillisecondArray>(array)?.value(row));
            write_json_str(&format_nanos_time(ms * 1_000_000), out)
        }
        DataType::Time64(TimeUnit::Microsecond) => {
            let us = i128::from(downcast::<Time64MicrosecondArray>(array)?.value(row));
            write_json_str(&format_nanos_time(us * 1_000), out)
        }
        DataType::Time64(TimeUnit::Nanosecond) => {
            let ns = i128::from(downcast::<Time64NanosecondArray>(array)?.value(row));
            write_json_str(&format_nanos_time(ns), out)
        }
        DataType::Time32(_) | DataType::Time64(_) => Err(RowWriteError::Unsupported(
            "unsupported Arrow time unit".to_owned(),
        )),
        DataType::Timestamp(unit, tz) => {
            let raw = timestamp_raw(array, *unit, row)?;
            write_json_str(&format_duckdb_timestamp(raw, *unit, tz.is_some()), out)
        }
        DataType::List(_) => {
            let list = downcast::<ListArray>(array)?;
            write_arrow_list(list.value(row).as_ref(), depth, in_object, out)
        }
        DataType::LargeList(_) => {
            let list = downcast::<LargeListArray>(array)?;
            write_arrow_list(list.value(row).as_ref(), depth, in_object, out)
        }
        DataType::FixedSizeList(..) => {
            let list = downcast::<FixedSizeListArray>(array)?;
            write_arrow_list(list.value(row).as_ref(), depth, in_object, out)
        }
        DataType::Struct(_) => {
            let st = downcast::<StructArray>(array)?;
            if in_object {
                write_arrow_struct_object(st, row, depth, out)
            } else {
                out.push_byte(b'"')?;
                let mut esc = EscapingJsonWriter { inner: out };
                write_arrow_struct_object(st, row, depth, &mut esc)?;
                out.push_byte(b'"')
            }
        }
        DataType::Map(..) => {
            let mp = downcast::<MapArray>(array)?;
            let entries = mp.value(row);
            if in_object {
                write_arrow_map_object(&entries, depth, out)
            } else {
                out.push_byte(b'"')?;
                let mut esc = EscapingJsonWriter { inner: out };
                write_arrow_map_object(&entries, depth, &mut esc)?;
                out.push_byte(b'"')
            }
        }
        DataType::Dictionary(key_ty, _) => {
            let (values, idx) = dictionary_target(array, key_ty, row)?;
            write_arrow_cell(values, idx, depth + 1, in_object, out)
        }
        other => Err(RowWriteError::Unsupported(format!(
            "column type {other:?} has no exact representation"
        ))),
    }
}

fn timestamp_raw(
    array: &dyn Array,
    unit: TimeUnit,
    row: usize,
) -> std::result::Result<i64, RowWriteError> {
    Ok(match unit {
        TimeUnit::Second => downcast::<TimestampSecondArray>(array)?.value(row),
        TimeUnit::Millisecond => downcast::<TimestampMillisecondArray>(array)?.value(row),
        TimeUnit::Microsecond => downcast::<TimestampMicrosecondArray>(array)?.value(row),
        TimeUnit::Nanosecond => downcast::<TimestampNanosecondArray>(array)?.value(row),
    })
}

fn dictionary_target<'a>(
    array: &'a dyn Array,
    key_ty: &DataType,
    row: usize,
) -> std::result::Result<(&'a dyn Array, usize), RowWriteError> {
    macro_rules! lookup {
        ($kt:ty) => {{
            let dict = downcast::<DictionaryArray<$kt>>(array)?;
            let idx =
                dict.keys().value(row).try_into().map_err(|_| {
                    RowWriteError::Unsupported("negative dictionary key".to_owned())
                })?;
            Ok((dict.values().as_ref(), idx))
        }};
    }
    match key_ty {
        DataType::Int8 => lookup!(Int8Type),
        DataType::Int16 => lookup!(Int16Type),
        DataType::Int32 => lookup!(Int32Type),
        DataType::Int64 => lookup!(Int64Type),
        DataType::UInt8 => lookup!(UInt8Type),
        DataType::UInt16 => lookup!(UInt16Type),
        DataType::UInt32 => lookup!(UInt32Type),
        DataType::UInt64 => lookup!(UInt64Type),
        _ => Err(RowWriteError::Unsupported(
            "unsupported dictionary key type".to_owned(),
        )),
    }
}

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

fn format_duckdb_date32(days: i32) -> String {
    if days == i32::MAX {
        return "infinity".to_owned();
    }
    if days <= i32::MIN + 1 {
        return "-infinity".to_owned();
    }
    format_days_since_epoch(i64::from(days))
}

fn format_duckdb_date64(ms: i64) -> String {
    if ms == i64::MAX {
        return "infinity".to_owned();
    }
    if ms <= i64::MIN + 1 {
        return "-infinity".to_owned();
    }
    format_days_since_epoch(ms.div_euclid(86_400_000))
}

/// Howard Hinnant's civil-from-days proleptic Gregorian calendar conversion (handles BC and
/// years > 9999 without falling back to `chrono` errors).
fn format_days_since_epoch(days: i64) -> String {
    let z = days + UNIX_TO_CIVIL_OFFSET;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    if year <= 0 {
        format!("{:04}-{m:02}-{d:02} BC", 1 - year)
    } else {
        format!("{year:04}-{m:02}-{d:02}")
    }
}

fn format_nanos_time(total_nanos: i128) -> String {
    let sign = if total_nanos < 0 { "-" } else { "" };
    let abs = total_nanos.unsigned_abs();
    let total_secs = abs / 1_000_000_000;
    let nanos = (abs % 1_000_000_000) as u32;
    let hours = total_secs / 3_600;
    let mins = (total_secs % 3_600) / 60;
    let secs = total_secs % 60;
    let mut out = format!("{sign}{hours:02}:{mins:02}:{secs:02}");
    if nanos > 0 {
        let mut frac = format!("{nanos:09}");
        while frac.ends_with('0') {
            frac.pop();
        }
        out.push('.');
        out.push_str(&frac);
    }
    out
}

fn format_duckdb_timestamp(raw: i64, unit: TimeUnit, is_tz: bool) -> String {
    if raw == i64::MAX {
        return "infinity".to_owned();
    }
    if raw <= i64::MIN + 1 {
        return "-infinity".to_owned();
    }
    let scale = match unit {
        TimeUnit::Second => 1_000_000_000,
        TimeUnit::Millisecond => 1_000_000,
        TimeUnit::Microsecond => 1_000,
        TimeUnit::Nanosecond => 1,
    };
    let total_nanos = i128::from(raw) * scale;
    let days = total_nanos.div_euclid(NANOS_PER_DAY) as i64;
    let nanos_in_day = total_nanos.rem_euclid(NANOS_PER_DAY);
    let date_part = format_days_since_epoch(days);
    let time_part = format_nanos_time(nanos_in_day);
    let (ymd, bc_suffix) = match date_part.strip_suffix(" BC") {
        Some(base) => (base, " BC"),
        None => (date_part.as_str(), ""),
    };
    let z = if is_tz { "Z" } else { "" };
    format!("{ymd}T{time_part}{z}{bc_suffix}")
}

fn columns_from_schema(schema: &duckdb::arrow::datatypes::SchemaRef) -> Vec<ColumnInfo> {
    schema
        .fields()
        .iter()
        .map(|field| {
            let (data_type, canonical_type) = types(field.data_type());
            ColumnInfo {
                name: field.name().clone(),
                data_type,
                canonical_type,
            }
        })
        .collect()
}

#[derive(Deserialize)]
struct DuckDbJsonError {
    exception_type: String,
    exception_message: String,
    #[serde(default)]
    position: Option<String>,
}

/// The errors that say what is wrong with the query. Others can quote values of rows.
fn refused(sql: &str, error: duckdb::Error) -> JobError {
    if matches!(error, duckdb::Error::FromSqlConversionFailure(_, _, _)) {
        return unsupported_type_error("column type has no exact representation");
    }
    const SAFE: [&str; 4] = ["Parser", "Binder", "Catalog", "Permission"];
    const VALUE_TYPES: [&str; 3] = ["Conversion", "Invalid Input", "Out of Range"];
    let text = error.to_string();
    if text.contains("Out of Memory") {
        return FileErrorCode::WorkerOutOfMemory.into();
    }
    let first = text.lines().next().unwrap_or_default();
    if let Some(idx) = first.find('{')
        && let Ok(parsed) = serde_json::from_str::<DuckDbJsonError>(&first[idx..])
    {
        if parsed.exception_type == "Out of Memory" {
            return FileErrorCode::WorkerOutOfMemory.into();
        }
        if parsed.exception_type == "Not Implemented" {
            return unsupported_type_error(
                "a column type or a function of the query is not supported",
            );
        }
        if SAFE.contains(&parsed.exception_type.as_str()) {
            let position = parsed
                .position
                .as_deref()
                .and_then(|p| p.parse::<usize>().ok())
                .map(|byte_offset| ErrorPosition::from_byte_offset(sql, byte_offset));
            return JobError::Query {
                kind: QueryErrorKind::Syntax,
                message: parsed.exception_message,
                position,
            };
        }
        if VALUE_TYPES.contains(&parsed.exception_type.as_str()) {
            return JobError::Query {
                kind: QueryErrorKind::Value,
                message: "a value is not valid for this operation".to_owned(),
                position: None,
            };
        }
        return JobError::Query {
            kind: QueryErrorKind::Syntax,
            message: "the query failed".to_owned(),
            position: None,
        };
    }

    const PLAIN_SAFE: [&str; 4] = [
        "Parser Error",
        "Binder Error",
        "Catalog Error",
        "Permission Error",
    ];
    if first.contains("Conversion Error")
        || first.contains("Invalid Input Error")
        || first.contains("Out of Range Error")
    {
        return JobError::Query {
            kind: QueryErrorKind::Value,
            message: "a value is not valid for this operation".to_owned(),
            position: None,
        };
    }
    let message = if PLAIN_SAFE.iter().any(|kind| first.contains(kind)) {
        first
    } else {
        "the query failed"
    };
    JobError::Query {
        kind: QueryErrorKind::Syntax,
        message: message.to_owned(),
        position: None,
    }
}

fn types(data_type: &DataType) -> (String, CanonicalType) {
    let (name, canonical) = match data_type {
        DataType::Boolean => ("BOOLEAN", CanonicalType::Boolean),
        DataType::Int8 | DataType::Int16 | DataType::Int32 | DataType::Int64 => {
            ("BIGINT", CanonicalType::Int64)
        }
        DataType::UInt8 | DataType::UInt16 | DataType::UInt32 => ("BIGINT", CanonicalType::Int64),
        DataType::UInt64 => ("UBIGINT", CanonicalType::Uint64),
        DataType::Float16 | DataType::Float32 | DataType::Float64 => {
            ("DOUBLE", CanonicalType::Float64)
        }
        DataType::Decimal32(precision, scale)
        | DataType::Decimal64(precision, scale)
        | DataType::Decimal128(precision, scale)
        | DataType::Decimal256(precision, scale) => {
            let name = format!("DECIMAL({precision},{scale})");
            return (name, CanonicalType::Decimal);
        }
        DataType::Utf8 | DataType::LargeUtf8 | DataType::Utf8View => {
            ("VARCHAR", CanonicalType::Text)
        }
        DataType::Date32 | DataType::Date64 => ("DATE", CanonicalType::Date),
        DataType::Time32(_) | DataType::Time64(_) => ("TIME", CanonicalType::Time),
        DataType::Timestamp(_, None) => ("TIMESTAMP", CanonicalType::Timestamp),
        DataType::Timestamp(_, Some(_)) => ("TIMESTAMPTZ", CanonicalType::TimestampTz),
        DataType::Binary
        | DataType::LargeBinary
        | DataType::BinaryView
        | DataType::FixedSizeBinary(_) => ("BLOB", CanonicalType::Binary),
        DataType::List(_) | DataType::LargeList(_) | DataType::FixedSizeList(..) => {
            ("LIST", CanonicalType::Array)
        }
        DataType::Struct(_) => ("STRUCT", CanonicalType::Json),
        DataType::Map(..) => ("MAP", CanonicalType::Json),
        DataType::Union(..) => ("UNION", CanonicalType::Unknown),
        DataType::Dictionary(_, val_ty) => return types(val_ty),
        _ => ("UNKNOWN", CanonicalType::Unknown),
    };
    (name.to_owned(), canonical)
}

#[cfg(test)]
mod tests {
    use duckdb::arrow::array::DurationMicrosecondArray;

    use super::*;

    #[test]
    fn check_duckdb_column_names_and_describe() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE t(name VARCHAR); INSERT INTO t VALUES ('An');")
            .unwrap();
        for sql in [
            "SELECT 1 AS a, 2 AS a",
            "SELECT 1 AS \"a\"\"b\", 2 AS 'c\"d'",
            "WITH x AS (SELECT 1 AS a, 2 AS b) SELECT a, b, a FROM x",
            "SELECT 1 AS a UNION ALL SELECT 2 AS b",
            "VALUES (1, 2)",
            "SELECT name AS dup, name AS dup, INTERVAL '1 day' AS iv FROM t WHERE name = 'An'",
        ] {
            let raw_names: Vec<String> = {
                let mut stmt = conn.prepare(sql).unwrap();
                let batches = stmt.stream_arrow([]).unwrap();
                batches
                    .get_schema()
                    .fields()
                    .iter()
                    .map(|f| f.name().clone())
                    .collect()
            };
            let desc_names = probe_real_column_names(&conn, sql, &[]);
            assert_eq!(
                desc_names.as_deref(),
                Some(raw_names.as_slice()),
                "sql={sql}"
            );
        }
        // Check DESCRIBE with parameter
        let sql_p = "SELECT name AS dup, name AS dup, INTERVAL '1 day' AS iv FROM t WHERE name = ?";
        let desc_p = probe_real_column_names(&conn, sql_p, &[Value::Text("An".to_owned())]);
        assert_eq!(
            desc_p.as_deref(),
            Some(&["dup".to_owned(), "dup".to_owned(), "iv".to_owned()][..])
        );

        // Verify restoring column metadata preserves empty, duplicate, and quoted names verbatim.
        let mut cols = vec![
            ColumnInfo {
                name: "c0".to_owned(),
                data_type: "VARCHAR".to_owned(),
                canonical_type: CanonicalType::Text,
            },
            ColumnInfo {
                name: "c1".to_owned(),
                data_type: "VARCHAR".to_owned(),
                canonical_type: CanonicalType::Text,
            },
            ColumnInfo {
                name: "c2".to_owned(),
                data_type: "VARCHAR".to_owned(),
                canonical_type: CanonicalType::Text,
            },
            ColumnInfo {
                name: "c3".to_owned(),
                data_type: "VARCHAR".to_owned(),
                canonical_type: CanonicalType::Text,
            },
        ];
        apply_column_metadata(
            &mut cols,
            Some(vec![
                String::new(),
                "a\"b".to_owned(),
                "dup".to_owned(),
                "dup".to_owned(),
            ]),
            Some(vec![
                None,
                None,
                None,
                Some(ColumnInfo {
                    name: "dup".to_owned(),
                    data_type: "INTERVAL".to_owned(),
                    canonical_type: CanonicalType::Unknown,
                }),
            ]),
        );
        let names: Vec<&str> = cols.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, vec!["", "a\"b", "dup", "dup"]);
    }

    #[test]
    fn unsupported_arrow_type_returns_clear_unsupported_error_never_null_or_row_too_large() {
        let arr = DurationMicrosecondArray::from(vec![Some(1_000_000)]);
        let mut buf = BoundedLineWriter::new();
        let err = write_arrow_cell(&arr, 0, 0, false, &mut buf).unwrap_err();
        assert!(
            matches!(err, RowWriteError::Unsupported(_)),
            "expected Unsupported, got {err:?}"
        );
    }

    #[test]
    fn deep_nesting_past_limit_returns_unsupported_not_row_too_large() {
        let conn = Connection::open_in_memory().unwrap();
        let mut expr = "1".to_owned();
        for _ in 0..35 {
            expr = format!("[{expr}]");
        }
        let sql = format!("SELECT {expr} AS deep");
        let mut out = Vec::new();
        stream_query(&conn, &[], &sql, &[], &mut out).unwrap();
        let text = String::from_utf8(out).unwrap();
        let last = text.lines().last().unwrap();
        let end: StreamEnd = serde_json::from_str(last).unwrap();
        assert!(
            matches!(
                end,
                StreamEnd::QueryError {
                    kind: QueryErrorKind::Unsupported,
                    ..
                }
            ),
            "expected Unsupported end marker, got {end:?}"
        );
    }

    #[test]
    fn variant_column_returns_unsupported() {
        let conn = Connection::open_in_memory().unwrap();
        for sql in [
            "SELECT CAST(1 AS VARIANT) AS v",
            "SELECT [CAST(1 AS VARIANT)] AS v",
            "SELECT {'a': CAST(1 AS VARIANT)} AS v",
        ] {
            let mut out = Vec::new();
            stream_query(&conn, &[], sql, &[], &mut out).unwrap();
            let text = String::from_utf8(out).unwrap();
            let last = text.lines().last().unwrap();
            let end: StreamEnd = serde_json::from_str(last).unwrap();
            assert!(
                matches!(
                    end,
                    StreamEnd::QueryError {
                        kind: QueryErrorKind::Unsupported,
                        ..
                    }
                ),
                "expected Unsupported end marker for `{sql}`, got {end:?}"
            );
        }
    }
}
