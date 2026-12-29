//! Rows of converted tables: a page of one, or the answer to a query.

use data2dash_protocol::{
    files::FileErrorCode,
    preview::SOURCE_VALUE_BYTES,
    sources::CanonicalType,
    worker::{ColumnInfo, Cut, Param, Rows, TableFile},
};
use duckdb::{
    Connection,
    arrow::{
        array::Array,
        datatypes::DataType,
        util::display::{ArrayFormatter, FormatOptions},
    },
    params_from_iter,
    types::Value,
};

use crate::{
    engine::{identifier, path_literal},
    error::{JobError, Result},
};

pub struct Limits {
    pub rows: usize,
    pub bytes: usize,
    /// A longer value is shortened. Only a page does that.
    pub cell_bytes: usize,
}

/// A page is at most this large.
const PAGE_BYTES: usize = 8 * 1024 * 1024;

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
        cell_bytes: SOURCE_VALUE_BYTES,
    };
    execute(connection, &sql, Vec::new(), limits)
}

pub fn query(
    connection: &Connection,
    tables: &[TableFile],
    sql: &str,
    params: &[Param],
    limits: Limits,
) -> Result<Rows> {
    for table in tables {
        connection.execute_batch(&format!(
            "CREATE VIEW {} AS SELECT * FROM read_parquet({})",
            identifier(&table.name),
            path_literal(&table.path)
        ))?;
    }
    let params = params
        .iter()
        .map(|param| match param {
            Param::Null => Value::Null,
            Param::Boolean(value) => Value::Boolean(*value),
            Param::Int64(value) => Value::BigInt(*value),
            Param::Float64(value) => Value::Double(*value),
            Param::Text(value) => Value::Text(value.clone()),
            Param::Bytes(value) => Value::Blob(value.clone()),
        })
        .collect();
    execute(connection, sql, params, limits)
}

fn execute(connection: &Connection, sql: &str, params: Vec<Value>, limits: Limits) -> Result<Rows> {
    let mut statement = connection.prepare(sql).map_err(refused)?;
    let batches = statement
        .stream_arrow(params_from_iter(params))
        .map_err(refused)?;
    let columns: Vec<ColumnInfo> = batches
        .get_schema()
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
        .collect();
    let options = FormatOptions::default();
    let mut result = Rows {
        columns,
        rows: Vec::new(),
        bytes: 0,
        cut: None,
    };
    for batch in batches {
        let batch = batch.map_err(refused)?;
        let formatters = batch
            .columns()
            .iter()
            .map(|column| ArrayFormatter::try_new(column.as_ref(), &options))
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|_| JobError::from(FileErrorCode::WorkerFailed))?;
        for row in 0..batch.num_rows() {
            if result.rows.len() >= limits.rows {
                result.cut = Some(Cut::Rows);
                return Ok(result);
            }
            let values: Vec<Option<String>> = batch
                .columns()
                .iter()
                .zip(&formatters)
                .map(|(column, formatter)| {
                    (!column.is_null(row)).then(|| {
                        let mut value = formatter.value(row).to_string();
                        value.truncate(value.floor_char_boundary(limits.cell_bytes));
                        value
                    })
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

/// The errors that say what is wrong with the query. Others can quote values of rows.
fn refused(error: duckdb::Error) -> JobError {
    const SAFE: [&str; 4] = [
        "Parser Error",
        "Binder Error",
        "Catalog Error",
        "Permission Error",
    ];
    let text = error.to_string();
    if text.contains("Out of Memory") {
        return FileErrorCode::WorkerOutOfMemory.into();
    }
    let first = text.lines().next().unwrap_or_default();
    let message = if SAFE.iter().any(|kind| first.contains(kind)) {
        first
    } else {
        "the query failed"
    };
    JobError::Query(message.to_owned())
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
        DataType::Binary | DataType::LargeBinary | DataType::FixedSizeBinary(_) => {
            ("BLOB", CanonicalType::Binary)
        }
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
