//! Parquet files. Their names and types come from the file, so there is nothing to correct. They
//! are written again, so that queries read only what we have checked.

use std::path::Path;

use data2dash_protocol::{
    files::{CellRange, ColumnPreview, FileErrorCode, Preview, TableChoice, TablePreview},
    sources::CanonicalType,
    worker::{ColumnInfo, ImportedTable, Source},
};
use duckdb::Connection;

use crate::{
    detect::names,
    engine::{identifier, path_literal},
    error::Result,
    limits::{MAX_COLUMNS, MAX_PARQUET_BYTES, MAX_ROWS},
};

const SAMPLE_ROWS: usize = 20;

struct Table {
    relation: String,
    row_count: u64,
    /// The name in the file, the name in the catalog, and the type.
    columns: Vec<(String, String, String)>,
}

pub fn preview(connection: &Connection, source: &Source) -> Result<Preview> {
    let table = open(connection, source)?;
    let columns = table
        .columns
        .iter()
        .zip(1..)
        .map(|((_, name, data_type), column)| ColumnPreview {
            column,
            name: name.clone(),
            data_type: data_type.clone(),
            column_type: None,
            issue: None,
            invalid_count: 0,
            invalid_examples: Vec::new(),
        })
        .collect();
    let mut statement = connection.prepare(&format!(
        "SELECT CAST(COLUMNS(*) AS VARCHAR) FROM {} LIMIT {SAMPLE_ROWS}",
        table.relation
    ))?;
    let width = table.columns.len();
    let sample = statement.query_map([], |row| (0..width).map(|index| row.get(index)).collect())?;
    let preview = TablePreview {
        name: name(source),
        sheet: None,
        range: range(&table),
        header_row: None,
        row_count: table.row_count,
        columns,
        sample: sample.collect::<duckdb::Result<_>>()?,
    };
    Ok(Preview {
        encoding: None,
        delimiter: None,
        sheets: Vec::new(),
        tables: vec![preview],
    })
}

pub fn import(connection: &Connection, source: &Source, out: &Path) -> Result<Vec<ImportedTable>> {
    let table = open(connection, source)?;
    let selected: Vec<String> = table
        .columns
        .iter()
        .map(|(old, new, _)| format!("{} AS {}", identifier(old), identifier(new)))
        .collect();
    let file = "t1.parquet".to_owned();
    connection.execute_batch(&format!(
        "COPY (SELECT {} FROM {}) TO {} (FORMAT parquet)",
        selected.join(", "),
        table.relation,
        path_literal(&out.join(&file)),
    ))?;
    let columns = table
        .columns
        .iter()
        .map(|(_, name, data_type)| ColumnInfo {
            name: name.clone(),
            data_type: data_type.clone(),
            canonical_type: canonical(data_type),
        })
        .collect();
    let choice = TableChoice {
        name: name(source),
        sheet: None,
        range: range(&table),
        header_row: None,
        columns: Vec::new(),
    };
    Ok(vec![ImportedTable {
        name: choice.name.clone(),
        file,
        row_count: table.row_count,
        columns,
        choice,
    }])
}

fn name(source: &Source) -> String {
    let name = source
        .previous
        .first()
        .map_or(&source.name, |table| &table.name);
    names::tables([name.clone()]).remove(0)
}

fn range(table: &Table) -> CellRange {
    CellRange {
        first_row: 1,
        // At most `MAX_ROWS` and `MAX_COLUMNS`.
        last_row: u32::try_from(table.row_count).unwrap_or(u32::MAX),
        first_column: 1,
        last_column: u32::try_from(table.columns.len()).unwrap_or(u32::MAX),
    }
}

fn open(connection: &Connection, source: &Source) -> Result<Table> {
    let path = path_literal(&source.input);
    let number = |sql: String| connection.query_row(&sql, [], |row| row.get::<_, u64>(0));
    let row_count = number(format!(
        "SELECT CAST(sum(num_rows) AS UBIGINT) FROM parquet_file_metadata({path})"
    ))?;
    if row_count > MAX_ROWS {
        return Err(FileErrorCode::TooManyRows.into());
    }
    let bytes = number(format!(
        "SELECT CAST(coalesce(sum(total_uncompressed_size), 0) AS UBIGINT)
         FROM parquet_metadata({path})"
    ))?;
    if bytes > MAX_PARQUET_BYTES {
        return Err(FileErrorCode::UnpackedTooLarge.into());
    }
    let relation = format!("read_parquet({path})");
    let mut statement = connection.prepare(&format!("DESCRIBE SELECT * FROM {relation}"))?;
    let described = statement.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    let described: Vec<(String, String)> = described.collect::<duckdb::Result<_>>()?;
    if described.len() > MAX_COLUMNS as usize {
        return Err(FileErrorCode::TooManyColumns.into());
    }
    let clean = names::columns(described.iter().map(|(name, _)| name.clone()));
    let columns = described
        .into_iter()
        .zip(clean)
        .map(|((old, data_type), new)| (old, new, data_type))
        .collect();
    Ok(Table {
        relation,
        row_count,
        columns,
    })
}

fn canonical(data_type: &str) -> CanonicalType {
    if data_type.ends_with(']') {
        return CanonicalType::Array;
    }
    let base = data_type.split('(').next().unwrap_or_default();
    match base {
        "BOOLEAN" => CanonicalType::Boolean,
        "TINYINT" | "SMALLINT" | "INTEGER" | "BIGINT" | "UTINYINT" | "USMALLINT" | "UINTEGER" => {
            CanonicalType::Int64
        }
        "UBIGINT" => CanonicalType::Uint64,
        "FLOAT" | "DOUBLE" => CanonicalType::Float64,
        "DECIMAL" | "HUGEINT" | "UHUGEINT" => CanonicalType::Decimal,
        "VARCHAR" | "ENUM" => CanonicalType::Text,
        "DATE" => CanonicalType::Date,
        "TIME" => CanonicalType::Time,
        "TIMESTAMP" | "TIMESTAMP_S" | "TIMESTAMP_MS" | "TIMESTAMP_NS" => CanonicalType::Timestamp,
        "TIMESTAMP WITH TIME ZONE" => CanonicalType::TimestampTz,
        "UUID" => CanonicalType::Uuid,
        "JSON" | "STRUCT" | "MAP" | "UNION" => CanonicalType::Json,
        "BLOB" => CanonicalType::Binary,
        _ => CanonicalType::Unknown,
    }
}
