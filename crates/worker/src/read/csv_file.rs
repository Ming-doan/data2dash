//! CSV and TSV: the delimiter and the encoding are detected here, and DuckDB reads the rows.

use std::{
    fs::File,
    io::{BufReader, Read},
    path::Path,
};

use data2dash_protocol::{
    files::{CellRange, FileErrorCode, FileFormat, TextEncoding},
    worker::Source,
};
use duckdb::Connection;

use super::{HEAD_COLUMNS, HEAD_ROWS, Sheet, Workbook, column, text};
use crate::{
    engine::{literal, path_literal},
    error::Result,
    limits::{MAX_COLUMNS, MAX_LINE_BYTES, MAX_ROWS},
};

/// The table that holds the loaded file.
pub const RELATION: &str = "s0";
const DELIMITERS: [u8; 4] = *b",;\t|";
/// The delimiter is found in this much of the start of the file.
const SAMPLE_BYTES: u64 = 256 * 1024;

pub fn open(connection: &Connection, source: &Source, work: &Path) -> Result<Workbook> {
    let encoding = match source.options.encoding {
        Some(encoding) => encoding,
        None => text::detect(&source.input)?,
    };
    // DuckDB reads UTF-8 as it is, and checks it.
    let converted = work.join("tmp").join("input.utf8");
    let path = if encoding == TextEncoding::Utf8 {
        source.input.as_path()
    } else {
        text::to_utf8(&source.input, &converted, encoding)?;
        converted.as_path()
    };
    let delimiter = match source.options.delimiter.as_deref() {
        Some(chosen) => match chosen.as_bytes() {
            [byte] if byte.is_ascii() && !matches!(byte, b'"' | b'\r' | b'\n') => *byte,
            _ => return Err(FileErrorCode::TableChoiceInvalid.into()),
        },
        None if source.format == FileFormat::Tsv => b'\t',
        None => find_delimiter(path)?,
    };
    let (rows, columns) = measure(path, delimiter)?;
    load(connection, path, delimiter, columns)?;
    let loaded: u64 =
        connection.query_row(&format!("SELECT count(*) FROM {RELATION}"), [], |row| {
            row.get(0)
        })?;
    if loaded == 0 || rows == 0 {
        return Err(FileErrorCode::FileEmpty.into());
    }
    let rows = u32::try_from(loaded).map_err(|_| FileErrorCode::TooManyRows)?;
    let sheet = Sheet {
        name: None,
        rows,
        columns,
        head: head(connection, columns)?,
        blocks: vec![CellRange {
            first_row: 1,
            last_row: rows,
            first_column: 1,
            last_column: columns,
        }],
        cells: None,
    };
    Ok(Workbook {
        encoding: Some(encoding),
        delimiter: Some(char::from(delimiter).to_string()),
        sheets: vec![sheet],
    })
}

fn reader<R: Read>(from: R, delimiter: u8) -> csv::Reader<R> {
    csv::ReaderBuilder::new()
        .delimiter(delimiter)
        .has_headers(false)
        .flexible(true)
        .from_reader(from)
}

/// The delimiter that splits most of the first rows into the same number of fields. Ties go to
/// the one with more fields, and then to the one that is earlier in the list.
fn find_delimiter(path: &Path) -> Result<u8> {
    let mut sample = Vec::new();
    File::open(path)?
        .take(SAMPLE_BYTES)
        .read_to_end(&mut sample)?;
    let mut best = (0, 0, DELIMITERS[0]);
    for delimiter in DELIMITERS {
        let mut counts = std::collections::HashMap::new();
        let mut record = csv::ByteRecord::new();
        let mut rows = reader(sample.as_slice(), delimiter);
        while rows.read_byte_record(&mut record).unwrap_or(false) {
            *counts.entry(record.len()).or_insert(0_usize) += 1;
        }
        let common = counts
            .into_iter()
            .filter(|(fields, _)| *fields > 1)
            .map(|(fields, rows)| (rows, fields))
            .max();
        if let Some((rows, fields)) = common
            && (rows, fields) > (best.0, best.1)
        {
            best = (rows, fields, delimiter);
        }
    }
    Ok(best.2)
}

/// Counts the rows and the most fields of a row. DuckDB must know the columns beforehand, or it
/// would drop the values of the longer rows.
fn measure(path: &Path, delimiter: u8) -> Result<(u64, u32)> {
    let mut rows = reader(BufReader::new(File::open(path)?), delimiter);
    let mut record = csv::ByteRecord::new();
    let (mut count, mut most) = (0, 0);
    while rows
        .read_byte_record(&mut record)
        .map_err(|_| FileErrorCode::FileCorrupted)?
    {
        count += 1;
        most = most.max(record.len());
        if count > MAX_ROWS {
            return Err(FileErrorCode::TooManyRows.into());
        }
        if most > MAX_COLUMNS as usize {
            return Err(FileErrorCode::TooManyColumns.into());
        }
    }
    let most = u32::try_from(most).map_err(|_| FileErrorCode::TooManyColumns)?;
    Ok((count, most.max(1)))
}

fn load(connection: &Connection, path: &Path, delimiter: u8, columns: u32) -> Result<()> {
    let types: Vec<String> = (1..=columns)
        .map(|number| format!("'{}': 'VARCHAR'", column(number)))
        .collect();
    let sql = format!(
        "CREATE TEMP TABLE {RELATION} AS SELECT row_number() OVER () AS r, * FROM read_csv(
             {path}, auto_detect = false, header = false, delim = {delimiter},
             quote = '\"', escape = '\"', columns = {{{types}}}, null_padding = true,
             strict_mode = false, parallel = false, max_line_size = {MAX_LINE_BYTES})",
        path = path_literal(path),
        delimiter = literal(&char::from(delimiter).to_string()),
        types = types.join(", "),
    );
    connection.execute_batch(&sql)?;
    Ok(())
}

fn head(connection: &Connection, columns: u32) -> Result<Vec<Vec<Option<String>>>> {
    let shown = columns.min(HEAD_COLUMNS);
    let names: Vec<String> = (1..=shown).map(column).collect();
    let mut statement = connection.prepare(&format!(
        "SELECT {} FROM {RELATION} WHERE r <= {HEAD_ROWS} ORDER BY r",
        names.join(", ")
    ))?;
    let rows = statement.query_map([], |row| {
        (0..shown as usize).map(|index| row.get(index)).collect()
    })?;
    Ok(rows.collect::<duckdb::Result<_>>()?)
}
