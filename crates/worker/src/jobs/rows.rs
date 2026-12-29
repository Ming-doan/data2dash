//! Rows of converted tables: a page of one, or the answer to a query.

use std::io::Write;

use data2dash_protocol::{
    files::FileErrorCode,
    sources::{CanonicalType, ErrorPosition},
    worker::{ColumnInfo, Cut, Param, QueryErrorKind, Rows, StreamEnd, StreamHeader, TableFile},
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
use serde::{Deserialize, Serialize, Serializer, ser::SerializeSeq};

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

fn prepare_and_stream(
    connection: &Connection,
    tables: &[TableFile],
    sql: &str,
    params: &[Param],
    out: &mut dyn Write,
) -> Result<Option<std::io::Error>> {
    prepare_views(connection, tables)?;
    let params = convert_params(params);
    let mut statement = connection.prepare(sql).map_err(|err| refused(sql, err))?;
    let batches = statement
        .stream_arrow(params_from_iter(params))
        .map_err(|err| refused(sql, err))?;
    let columns = columns_from_schema(&batches.get_schema());
    if let Err(err) = write_control_line(out, &StreamHeader { columns }) {
        return Ok(Some(err));
    }

    let options = FormatOptions::default();
    let mut line_writer = BoundedLineWriter::new();
    for batch in batches {
        let batch = batch.map_err(|err| refused(sql, err))?;
        let formatters = batch
            .columns()
            .iter()
            .map(|column| ArrayFormatter::try_new(column.as_ref(), &options))
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|_| JobError::from(FileErrorCode::WorkerFailed))?;
        for row in 0..batch.num_rows() {
            let line = ArrowRowLine {
                columns: batch.columns(),
                formatters: &formatters,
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
    columns: &'a [duckdb::arrow::array::ArrayRef],
    formatters: &'a [ArrayFormatter<'a>],
    row: usize,
}

impl Serialize for ArrowRowLine<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        struct FormattedCell<'a>(&'a ArrayFormatter<'a>, usize);
        impl Serialize for FormattedCell<'_> {
            fn serialize<S: Serializer>(
                &self,
                serializer: S,
            ) -> std::result::Result<S::Ok, S::Error> {
                serializer.collect_str(&self.0.value(self.1))
            }
        }

        let mut seq = serializer.serialize_seq(Some(self.columns.len()))?;
        for (column, formatter) in self.columns.iter().zip(self.formatters) {
            if column.is_null(self.row) {
                seq.serialize_element(&Option::<()>::None)?;
            } else {
                seq.serialize_element(&FormattedCell(formatter, self.row))?;
            }
        }
        seq.end()
    }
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

fn execute(connection: &Connection, sql: &str, params: Vec<Value>, limits: Limits) -> Result<Rows> {
    let mut statement = connection.prepare(sql).map_err(|err| refused(sql, err))?;
    let batches = statement
        .stream_arrow(params_from_iter(params))
        .map_err(|err| refused(sql, err))?;
    let columns = columns_from_schema(&batches.get_schema());
    let options = FormatOptions::default();
    let mut result = Rows {
        columns,
        rows: Vec::new(),
        bytes: 0,
        cut: None,
    };
    for batch in batches {
        let batch = batch.map_err(|err| refused(sql, err))?;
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
                    (!column.is_null(row)).then(|| formatter.value(row).to_string())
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
