//! Rows of converted tables: a page of one, or the answer to a query.

use std::{fmt::Write as _, io::Write};

use base64::{display::Base64Display, prelude::BASE64_STANDARD};
use data2dash_protocol::{
    files::FileErrorCode,
    sources::{CanonicalType, ErrorPosition},
    worker::{ColumnInfo, Cut, Param, QueryErrorKind, Rows, StreamEnd, StreamHeader, TableFile},
};
use duckdb::{
    Connection,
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
        util::display::{ArrayFormatter, FormatOptions},
    },
    core::LogicalTypeId,
    params_from_iter,
    types::Value,
};
use serde::{
    Deserialize, Serialize, Serializer,
    ser::{Error as SerError, SerializeSeq},
};

use crate::{
    engine::{identifier, path_literal},
    error::{JobError, Result},
    stream::{BoundedLineWriter, RowWriteError, write_control_line},
};

pub struct Limits {
    pub rows: usize,
    pub bytes: usize,
}

/// A page is at most this large.
const PAGE_BYTES: usize = 8 * 1024 * 1024;
const MAX_NESTING_DEPTH: usize = 32;
const NANOS_PER_SEC: i128 = 1_000_000_000;
const NANOS_PER_DAY: i128 = 86_400 * NANOS_PER_SEC;
/// Unix epoch (1970-01-01) expressed as days since 0000-03-01 in Howard Hinnant's algorithm.
const UNIX_TO_CIVIL_OFFSET: i64 = 719_468;

pub fn page(
    connection: &Connection,
    table: &TableFile,
    offset: u64,
    limit: u32,
    sort: &[(String, bool)],
) -> Result<Rows> {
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
    let limits = Limits {
        rows: limit as usize,
        bytes: PAGE_BYTES,
    };
    execute(connection, &sql, Vec::new(), limits)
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

fn convert_params(params: &[Param]) -> Vec<Value> {
    params
        .iter()
        .map(|param| match param {
            Param::Null => Value::Null,
            Param::Boolean(value) => Value::Boolean(*value),
            Param::Int64(value) => Value::BigInt(*value),
            Param::Float64(value) => Value::Double(*value),
            Param::Text(value) => Value::Text(value.clone()),
            Param::Bytes(value) => Value::Blob(value.clone()),
        })
        .collect()
}

fn logical_type_needs_varchar(ty: &duckdb::core::LogicalTypeHandle) -> bool {
    match ty.id() {
        LogicalTypeId::Bit
        | LogicalTypeId::TimeTZ
        | LogicalTypeId::Interval
        | LogicalTypeId::Union
        | LogicalTypeId::Variant
        | LogicalTypeId::Geometry
        | LogicalTypeId::Bignum => true,
        LogicalTypeId::List | LogicalTypeId::Array => {
            ty.num_children() > 0 && logical_type_needs_varchar(&ty.child(0))
        }
        _ => false,
    }
}

fn column_info_from_logical(name: String, ty: &duckdb::core::LogicalTypeHandle) -> ColumnInfo {
    match ty.id() {
        LogicalTypeId::Bit => ColumnInfo {
            name,
            data_type: "BIT".to_owned(),
            canonical_type: CanonicalType::Text,
        },
        LogicalTypeId::TimeTZ => ColumnInfo {
            name,
            data_type: "TIMETZ".to_owned(),
            canonical_type: CanonicalType::Time,
        },
        LogicalTypeId::Interval => ColumnInfo {
            name,
            data_type: "INTERVAL".to_owned(),
            canonical_type: CanonicalType::Unknown,
        },
        LogicalTypeId::Hugeint => ColumnInfo {
            name,
            data_type: "HUGEINT".to_owned(),
            canonical_type: CanonicalType::Decimal,
        },
        LogicalTypeId::UHugeint => ColumnInfo {
            name,
            data_type: "UHUGEINT".to_owned(),
            canonical_type: CanonicalType::Decimal,
        },
        _ => ColumnInfo {
            name,
            data_type: format!("{:?}", ty.id()),
            canonical_type: CanonicalType::Unknown,
        },
    }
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

fn prepare_and_stream(
    connection: &Connection,
    tables: &[TableFile],
    sql: &str,
    params: &[Param],
    out: &mut dyn Write,
) -> Result<Option<std::io::Error>> {
    prepare_views(connection, tables)?;
    let params = convert_params(params);
    // Validate the unwrapped query first so prepare/binder error positions align cleanly.
    let statement = connection.prepare(sql).map_err(|err| refused(sql, err))?;

    let inner = sql.trim().trim_end_matches(';');
    let real_names = probe_real_column_names(connection, inner, &params);
    let probe_sql = format!("SELECT * FROM ({inner}\n) AS _d2d_probe LIMIT 0");
    let mut wrapped_info: Option<(String, Vec<String>, Vec<Option<ColumnInfo>>)> = None;
    if let Ok(mut probe_stmt) = connection.prepare(&probe_sql)
        && let Ok(probe_rows) = probe_stmt.query(params_from_iter(params.iter().cloned()))
        && let Some(exec) = probe_rows.as_ref()
    {
        let count = exec.column_count();
        let real_names = real_names.filter(|names| names.len() == count);
        let mut any_cast = false;
        let mut aliases = Vec::with_capacity(count);
        let mut projections = Vec::with_capacity(count);
        let mut column_names = Vec::with_capacity(count);
        let mut overrides = Vec::with_capacity(count);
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
            if logical_type_needs_varchar(&logical_ty) {
                any_cast = true;
                projections.push(format!("CAST({alias} AS VARCHAR)"));
                overrides.push(Some(column_info_from_logical(col_name, &logical_ty)));
            } else {
                projections.push(alias);
                overrides.push(None);
            }
        }
        if any_cast {
            let wrapped_sql = format!(
                "SELECT {} FROM ({inner}\n) AS _d2d_q({})",
                projections.join(", "),
                aliases.join(", ")
            );
            wrapped_info = Some((wrapped_sql, column_names, overrides));
        }
    }

    let (mut exec_stmt, restored_names, overrides) = match wrapped_info {
        Some((wrapped_sql, column_names, overrides)) => {
            drop(statement);
            (
                connection
                    .prepare(&wrapped_sql)
                    .map_err(|err| refused(sql, err))?,
                Some(column_names),
                Some(overrides),
            )
        }
        None => (statement, None, None),
    };

    let batches = exec_stmt
        .stream_arrow(params_from_iter(params))
        .map_err(|err| refused(sql, err))?;
    let mut columns = columns_from_schema(&batches.get_schema());
    apply_column_metadata(&mut columns, restored_names, overrides);

    if let Err(err) = write_control_line(out, &StreamHeader { columns }) {
        return Ok(Some(err));
    }

    let mut line_writer = BoundedLineWriter::new();
    for batch in batches {
        let batch = batch.map_err(|err| refused(sql, err))?;
        for row in 0..batch.num_rows() {
            let line = ArrowRowLine {
                columns: batch.columns(),
                row,
            };
            match line_writer.write_row(out, &line) {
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
                Err(RowWriteError::Io(io_err)) => return Ok(Some(io_err)),
            }
        }
    }
    if let Err(io_err) = write_control_line(out, &StreamEnd::Ok {}) {
        return Ok(Some(io_err));
    }
    Ok(None)
}

struct ArrowRowLine<'a> {
    columns: &'a [ArrayRef],
    row: usize,
}

impl Serialize for ArrowRowLine<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(self.columns.len()))?;
        for column in self.columns {
            seq.serialize_element(&ArrowCell {
                array: column.as_ref(),
                row: self.row,
                mode: CellMode::TopLevel,
                depth: 0,
            })?;
        }
        seq.end()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CellMode {
    TopLevel,
    ListItem,
}

struct ArrowCell<'a> {
    array: &'a dyn Array,
    row: usize,
    mode: CellMode,
    depth: usize,
}

impl Serialize for ArrowCell<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serialize_arrow_value(self.array, self.row, self.mode, self.depth, serializer)
    }
}

fn downcast<T: 'static, E: SerError>(array: &dyn Array) -> std::result::Result<&T, E> {
    array
        .as_any()
        .downcast_ref::<T>()
        .ok_or_else(|| SerError::custom("unexpected Arrow array backing type"))
}

fn serialize_float_wire<S: Serializer>(
    value: f64,
    mode: CellMode,
    serializer: S,
) -> std::result::Result<S::Ok, S::Error> {
    if value.is_nan() {
        serializer.serialize_str("NaN")
    } else if value == f64::INFINITY {
        serializer.serialize_str("Infinity")
    } else if value == f64::NEG_INFINITY {
        serializer.serialize_str("-Infinity")
    } else {
        let normalized = if value == 0.0 { 0.0 } else { value };
        if mode == CellMode::TopLevel {
            let mut num = String::new();
            let _ = write!(num, "{normalized}");
            serializer.serialize_str(&num)
        } else {
            serializer.serialize_f64(normalized)
        }
    }
}

fn serialize_binary_wire<S: Serializer>(
    bytes: &[u8],
    mode: CellMode,
    serializer: S,
) -> std::result::Result<S::Ok, S::Error> {
    if mode == CellMode::TopLevel {
        use serde::ser::SerializeMap;
        struct Display<'a>(&'a [u8]);
        impl Serialize for Display<'_> {
            fn serialize<S: Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
                s.collect_str(&Base64Display::new(self.0, &BASE64_STANDARD))
            }
        }
        let mut map = serializer.serialize_map(Some(1))?;
        map.serialize_entry("b", &Display(bytes))?;
        map.end()
    } else {
        serializer.collect_str(&Base64Display::new(bytes, &BASE64_STANDARD))
    }
}

fn serialize_array_slice<S: Serializer>(
    values: &dyn Array,
    depth: usize,
    serializer: S,
) -> std::result::Result<S::Ok, S::Error> {
    let mut seq = serializer.serialize_seq(Some(values.len()))?;
    for idx in 0..values.len() {
        seq.serialize_element(&ArrowCell {
            array: values,
            row: idx,
            mode: CellMode::ListItem,
            depth: depth + 1,
        })?;
    }
    seq.end()
}

fn serialize_arrow_value<S: Serializer>(
    array: &dyn Array,
    row: usize,
    mode: CellMode,
    depth: usize,
    serializer: S,
) -> std::result::Result<S::Ok, S::Error> {
    if array.is_null(row) {
        return serializer.serialize_none();
    }
    if depth >= MAX_NESTING_DEPTH {
        return Err(SerError::custom("nested Arrow value exceeds max depth"));
    }

    match array.data_type() {
        DataType::Null => serializer.serialize_none(),
        DataType::Boolean => {
            let v = downcast::<BooleanArray, _>(array)?.value(row);
            if mode == CellMode::TopLevel {
                serializer.serialize_str(if v { "true" } else { "false" })
            } else {
                serializer.serialize_bool(v)
            }
        }
        DataType::Int8 => serializer.collect_str(&downcast::<Int8Array, _>(array)?.value(row)),
        DataType::Int16 => serializer.collect_str(&downcast::<Int16Array, _>(array)?.value(row)),
        DataType::Int32 => serializer.collect_str(&downcast::<Int32Array, _>(array)?.value(row)),
        DataType::Int64 => serializer.collect_str(&downcast::<Int64Array, _>(array)?.value(row)),
        DataType::UInt8 => serializer.collect_str(&downcast::<UInt8Array, _>(array)?.value(row)),
        DataType::UInt16 => serializer.collect_str(&downcast::<UInt16Array, _>(array)?.value(row)),
        DataType::UInt32 => serializer.collect_str(&downcast::<UInt32Array, _>(array)?.value(row)),
        DataType::UInt64 => serializer.collect_str(&downcast::<UInt64Array, _>(array)?.value(row)),
        DataType::Float16 => {
            let v = f64::from(f32::from(downcast::<Float16Array, _>(array)?.value(row)));
            serialize_float_wire(v, mode, serializer)
        }
        DataType::Float32 => {
            let v = widen_float(downcast::<Float32Array, _>(array)?.value(row));
            serialize_float_wire(v, mode, serializer)
        }
        DataType::Float64 => {
            let v = downcast::<Float64Array, _>(array)?.value(row);
            serialize_float_wire(v, mode, serializer)
        }
        DataType::Decimal32(..) => {
            serializer.serialize_str(&downcast::<Decimal32Array, _>(array)?.value_as_string(row))
        }
        DataType::Decimal64(..) => {
            serializer.serialize_str(&downcast::<Decimal64Array, _>(array)?.value_as_string(row))
        }
        DataType::Decimal128(..) => {
            serializer.serialize_str(&downcast::<Decimal128Array, _>(array)?.value_as_string(row))
        }
        DataType::Decimal256(..) => {
            serializer.serialize_str(&downcast::<Decimal256Array, _>(array)?.value_as_string(row))
        }
        DataType::Utf8 => serializer.serialize_str(downcast::<StringArray, _>(array)?.value(row)),
        DataType::LargeUtf8 => {
            serializer.serialize_str(downcast::<LargeStringArray, _>(array)?.value(row))
        }
        DataType::Utf8View => {
            serializer.serialize_str(downcast::<StringViewArray, _>(array)?.value(row))
        }
        DataType::Binary => serialize_binary_wire(
            downcast::<BinaryArray, _>(array)?.value(row),
            mode,
            serializer,
        ),
        DataType::LargeBinary => serialize_binary_wire(
            downcast::<LargeBinaryArray, _>(array)?.value(row),
            mode,
            serializer,
        ),
        DataType::FixedSizeBinary(_) => serialize_binary_wire(
            downcast::<FixedSizeBinaryArray, _>(array)?.value(row),
            mode,
            serializer,
        ),
        DataType::BinaryView => serialize_binary_wire(
            downcast::<BinaryViewArray, _>(array)?.value(row),
            mode,
            serializer,
        ),
        DataType::Date32 => {
            let days = downcast::<Date32Array, _>(array)?.value(row);
            serializer.serialize_str(&format_duckdb_date32(days))
        }
        DataType::Date64 => {
            let ms = downcast::<Date64Array, _>(array)?.value(row);
            serializer.serialize_str(&format_duckdb_date64(ms))
        }
        DataType::Time32(TimeUnit::Second) => {
            let s = i128::from(downcast::<Time32SecondArray, _>(array)?.value(row));
            serializer.serialize_str(&format_nanos_time(s * NANOS_PER_SEC))
        }
        DataType::Time32(TimeUnit::Millisecond) => {
            let ms = i128::from(downcast::<Time32MillisecondArray, _>(array)?.value(row));
            serializer.serialize_str(&format_nanos_time(ms * 1_000_000))
        }
        DataType::Time64(TimeUnit::Microsecond) => {
            let us = i128::from(downcast::<Time64MicrosecondArray, _>(array)?.value(row));
            serializer.serialize_str(&format_nanos_time(us * 1_000))
        }
        DataType::Time64(TimeUnit::Nanosecond) => {
            let ns = i128::from(downcast::<Time64NanosecondArray, _>(array)?.value(row));
            serializer.serialize_str(&format_nanos_time(ns))
        }
        DataType::Time32(_) | DataType::Time64(_) => {
            Err(SerError::custom("unsupported Arrow time unit"))
        }
        DataType::Timestamp(unit, tz) => {
            let raw = timestamp_raw(array, *unit, row)?;
            serializer.serialize_str(&format_duckdb_timestamp(raw, *unit, tz.is_some()))
        }
        DataType::List(_) => {
            let list = downcast::<ListArray, _>(array)?;
            serialize_array_slice(list.value(row).as_ref(), depth, serializer)
        }
        DataType::LargeList(_) => {
            let list = downcast::<LargeListArray, _>(array)?;
            serialize_array_slice(list.value(row).as_ref(), depth, serializer)
        }
        DataType::FixedSizeList(..) => {
            let list = downcast::<FixedSizeListArray, _>(array)?;
            serialize_array_slice(list.value(row).as_ref(), depth, serializer)
        }
        DataType::Struct(_) => {
            let st = downcast::<StructArray, _>(array)?;
            let json_val = arrow_struct_to_json(st, row, depth)?;
            let json_text = serde_json::to_string(&json_val).map_err(SerError::custom)?;
            serializer.serialize_str(&json_text)
        }
        DataType::Map(..) => {
            let mp = downcast::<MapArray, _>(array)?;
            let entries = mp.value(row);
            let json_val = arrow_map_to_json(&entries, depth)?;
            let json_text = serde_json::to_string(&json_val).map_err(SerError::custom)?;
            serializer.serialize_str(&json_text)
        }
        DataType::Dictionary(key_ty, _) => {
            let (values, idx) = dictionary_target(array, key_ty, row)?;
            serialize_arrow_value(values, idx, mode, depth + 1, serializer)
        }
        other => Err(SerError::custom(format!(
            "unsupported Arrow column type {other:?}"
        ))),
    }
}

fn timestamp_raw<E: SerError>(
    array: &dyn Array,
    unit: TimeUnit,
    row: usize,
) -> std::result::Result<i64, E> {
    Ok(match unit {
        TimeUnit::Second => downcast::<TimestampSecondArray, _>(array)?.value(row),
        TimeUnit::Millisecond => downcast::<TimestampMillisecondArray, _>(array)?.value(row),
        TimeUnit::Microsecond => downcast::<TimestampMicrosecondArray, _>(array)?.value(row),
        TimeUnit::Nanosecond => downcast::<TimestampNanosecondArray, _>(array)?.value(row),
    })
}

fn dictionary_target<'a, E: SerError>(
    array: &'a dyn Array,
    key_ty: &DataType,
    row: usize,
) -> std::result::Result<(&'a dyn Array, usize), E> {
    macro_rules! lookup {
        ($kt:ty) => {{
            let dict = downcast::<DictionaryArray<$kt>, _>(array)?;
            let idx = dict
                .keys()
                .value(row)
                .try_into()
                .map_err(|_| SerError::custom("negative dictionary key"))?;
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
        _ => Err(SerError::custom("unsupported dictionary key type")),
    }
}

fn arrow_struct_to_json<E: SerError>(
    st: &StructArray,
    row: usize,
    depth: usize,
) -> std::result::Result<serde_json::Value, E> {
    if depth >= MAX_NESTING_DEPTH {
        return Err(SerError::custom("nested struct exceeds max depth"));
    }
    let mut map = serde_json::Map::with_capacity(st.num_columns());
    for (field, col) in st.fields().iter().zip(st.columns()) {
        let val = arrow_value_to_json(col.as_ref(), row, depth + 1)?;
        map.insert(field.name().clone(), val);
    }
    Ok(serde_json::Value::Object(map))
}

fn arrow_map_to_json<E: SerError>(
    entries: &StructArray,
    depth: usize,
) -> std::result::Result<serde_json::Value, E> {
    if depth >= MAX_NESTING_DEPTH || entries.num_columns() < 2 {
        return Err(SerError::custom("invalid or deeply nested map"));
    }
    let keys = entries.column(0).as_ref();
    let vals = entries.column(1).as_ref();
    let mut map = serde_json::Map::with_capacity(entries.len());
    for idx in 0..entries.len() {
        let key_json = arrow_value_to_json(keys, idx, depth + 1)?;
        let key_str = match key_json {
            serde_json::Value::String(s) => s,
            other => other.to_string(),
        };
        let val_json = arrow_value_to_json(vals, idx, depth + 1)?;
        map.insert(key_str, val_json);
    }
    Ok(serde_json::Value::Object(map))
}

fn arrow_value_to_json<E: SerError>(
    array: &dyn Array,
    row: usize,
    depth: usize,
) -> std::result::Result<serde_json::Value, E> {
    if array.is_null(row) {
        return Ok(serde_json::Value::Null);
    }
    if depth >= MAX_NESTING_DEPTH {
        return Err(SerError::custom("nested JSON field exceeds max depth"));
    }
    match array.data_type() {
        DataType::Null => Ok(serde_json::Value::Null),
        DataType::Boolean => Ok(serde_json::Value::Bool(
            downcast::<BooleanArray, _>(array)?.value(row),
        )),
        DataType::Int8 => Ok(serde_json::json!(
            downcast::<Int8Array, _>(array)?.value(row)
        )),
        DataType::Int16 => Ok(serde_json::json!(
            downcast::<Int16Array, _>(array)?.value(row)
        )),
        DataType::Int32 => Ok(serde_json::json!(
            downcast::<Int32Array, _>(array)?.value(row)
        )),
        DataType::Int64 => Ok(serde_json::json!(
            downcast::<Int64Array, _>(array)?.value(row)
        )),
        DataType::UInt8 => Ok(serde_json::json!(
            downcast::<UInt8Array, _>(array)?.value(row)
        )),
        DataType::UInt16 => Ok(serde_json::json!(
            downcast::<UInt16Array, _>(array)?.value(row)
        )),
        DataType::UInt32 => Ok(serde_json::json!(
            downcast::<UInt32Array, _>(array)?.value(row)
        )),
        DataType::UInt64 => Ok(serde_json::json!(
            downcast::<UInt64Array, _>(array)?.value(row)
        )),
        DataType::Float16 => json_float(f64::from(f32::from(
            downcast::<Float16Array, _>(array)?.value(row),
        ))),
        DataType::Float32 => {
            json_float(widen_float(downcast::<Float32Array, _>(array)?.value(row)))
        }
        DataType::Float64 => json_float(downcast::<Float64Array, _>(array)?.value(row)),
        DataType::List(_) => {
            let list = downcast::<ListArray, _>(array)?;
            let slice = list.value(row);
            arrow_slice_to_json(slice.as_ref(), depth)
        }
        DataType::LargeList(_) => {
            let list = downcast::<LargeListArray, _>(array)?;
            let slice = list.value(row);
            arrow_slice_to_json(slice.as_ref(), depth)
        }
        DataType::FixedSizeList(..) => {
            let list = downcast::<FixedSizeListArray, _>(array)?;
            let slice = list.value(row);
            arrow_slice_to_json(slice.as_ref(), depth)
        }
        DataType::Struct(_) => arrow_struct_to_json(downcast::<StructArray, _>(array)?, row, depth),
        DataType::Map(..) => {
            let entries = downcast::<MapArray, _>(array)?.value(row);
            arrow_map_to_json(&entries, depth)
        }
        DataType::Dictionary(key_ty, _) => {
            let (values, idx) = dictionary_target(array, key_ty, row)?;
            arrow_value_to_json(values, idx, depth + 1)
        }
        _ => {
            // Reuse scalar formatting (dates, times, decimals, binary, strings).
            let val = serde_json::to_value(ArrowCell {
                array,
                row,
                mode: CellMode::ListItem,
                depth,
            })
            .map_err(SerError::custom)?;
            Ok(val)
        }
    }
}

fn arrow_slice_to_json<E: SerError>(
    slice: &dyn Array,
    depth: usize,
) -> std::result::Result<serde_json::Value, E> {
    let mut items = Vec::with_capacity(slice.len());
    for i in 0..slice.len() {
        items.push(arrow_value_to_json(slice, i, depth + 1)?);
    }
    Ok(serde_json::Value::Array(items))
}

fn json_float<E: SerError>(value: f64) -> std::result::Result<serde_json::Value, E> {
    if value.is_nan() {
        Ok(serde_json::Value::String("NaN".to_owned()))
    } else if value == f64::INFINITY {
        Ok(serde_json::Value::String("Infinity".to_owned()))
    } else if value == f64::NEG_INFINITY {
        Ok(serde_json::Value::String("-Infinity".to_owned()))
    } else {
        let normalized = if value == 0.0 { 0.0 } else { value };
        serde_json::Number::from_f64(normalized)
            .map(serde_json::Value::Number)
            .ok_or_else(|| SerError::custom("invalid float"))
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
    format!("{ymd}T{time_part}{bc_suffix}{z}")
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

const PREVIEW_FORMAT: FormatOptions = FormatOptions::new().with_display_error(true);

fn format_preview_cell(array: &dyn Array, row: usize) -> Option<String> {
    if array.is_null(row) {
        return None;
    }
    let val = serde_json::to_value(ArrowCell {
        array,
        row,
        mode: CellMode::ListItem,
        depth: 0,
    })
    .ok()?;
    Some(match val {
        serde_json::Value::String(s) => s,
        other => other.to_string(),
    })
}

fn execute(connection: &Connection, sql: &str, params: Vec<Value>, limits: Limits) -> Result<Rows> {
    let mut statement = connection.prepare(sql).map_err(|err| refused(sql, err))?;
    let batches = statement
        .stream_arrow(params_from_iter(params))
        .map_err(|err| refused(sql, err))?;
    let columns = columns_from_schema(&batches.get_schema());
    let mut result = Rows {
        columns,
        rows: Vec::new(),
        bytes: 0,
        cut: None,
    };
    for batch in batches {
        let batch = batch.map_err(|err| refused(sql, err))?;
        let formatters: Vec<Option<ArrayFormatter<'_>>> = batch
            .columns()
            .iter()
            .map(|column| ArrayFormatter::try_new(column.as_ref(), &PREVIEW_FORMAT).ok())
            .collect();
        for row in 0..batch.num_rows() {
            if result.rows.len() >= limits.rows {
                result.cut = Some(Cut::Rows);
                return Ok(result);
            }
            let values: Vec<Option<String>> = batch
                .columns()
                .iter()
                .zip(formatters.iter())
                .map(|(column, formatter)| {
                    if column.is_null(row) {
                        None
                    } else if let Some(fmt) = formatter {
                        fmt.value(row).try_to_string().ok()
                    } else {
                        format_preview_cell(column.as_ref(), row)
                    }
                })
                .collect();
            // Each value costs some bytes in the answer, also when it is empty.
            let size: usize = values
                .iter()
                .map(|value| value.as_ref().map_or(4, |value| value.len() + 2))
                .sum();
            if result.bytes as usize + size > limits.bytes {
                result.cut = Some(Cut::Bytes);
                return Ok(result);
            }
            result.bytes += size as u64;
            result.rows.push(values);
        }
    }
    Ok(result)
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
        DataType::Struct(_) | DataType::Map(..) | DataType::Union(..) => {
            ("STRUCT", CanonicalType::Json)
        }
        _ => ("UNKNOWN", CanonicalType::Unknown),
    };
    (name.to_owned(), canonical)
}

#[cfg(test)]
mod tests {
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
}
