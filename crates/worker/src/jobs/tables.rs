//! Preview and import of the tables of a CSV, TSV or Excel file.

use std::path::Path;

use data2dash_protocol::{
    files::{
        CellRange, ColumnChoice, ColumnIssue, ColumnPreview, ColumnType, FileErrorCode, Preview,
        ReadOptions, SheetHead, TableChoice, TablePreview,
    },
    sources::CanonicalType,
    worker::{ColumnInfo, ImportedTable, SheetValuesSource, Source},
};
use duckdb::Connection;

use crate::{
    detect::{header, names, types::Stats},
    engine::{identifier, path_literal},
    error::{JobError, Result},
    limits::MAX_TABLES,
    read::{self, Sheet, Workbook, column},
};

const SAMPLE_ROWS: usize = 20;
const MAX_EXAMPLES: usize = 5;
/// Columns that one query counts, so that no query has thousands of aggregates.
const BATCH: usize = 32;
/// Spaces, tabs and line breaks, as SQL.
const BLANK: &str = "' ' || chr(9) || chr(10) || chr(13)";

/// A table of the file, as it will be imported.
struct Table {
    choice: TableChoice,
    relation: String,
    /// The condition that picks the rows with values.
    rows: String,
    columns: Vec<Column>,
    row_count: u64,
}

struct Column {
    number: u32,
    name: String,
    column_type: ColumnType,
    stats: Stats,
    issue: Option<ColumnIssue>,
    invalid: u64,
}

impl Column {
    fn value(&self) -> String {
        trimmed(&column(self.number))
    }

    /// The SQL that gives the value in its type, over a relation with `column` and `v<number>`.
    fn converted(&self) -> String {
        let value = format!("v{}", self.number);
        self.stats
            .convert(self.column_type, &value, &column(self.number))
    }

    fn data_type(&self) -> String {
        self.stats.data_type(self.column_type)
    }
}

fn trimmed(column: &str) -> String {
    format!("nullif(trim({column}, {BLANK}), '')")
}

pub fn preview(connection: &Connection, source: &Source, work: &Path) -> Result<Preview> {
    let book = read::open(connection, source, work)?;
    preview_book(
        connection,
        &book,
        &source.name,
        &source.options,
        &source.previous,
    )
}

pub fn preview_sheet_values(
    connection: &Connection,
    source: &SheetValuesSource,
) -> Result<Preview> {
    let book = read::open_sheet_values(&source.input)?;
    preview_book(
        connection,
        &book,
        &source.name,
        &source.options,
        &source.previous,
    )
}

fn preview_book(
    connection: &Connection,
    book: &Workbook,
    name: &str,
    options: &ReadOptions,
    previous: &[ImportedTable],
) -> Result<Preview> {
    let tables = plan(connection, name, options, previous, book)?;
    let tables = tables
        .iter()
        .map(|table| table_preview(connection, table))
        .collect::<Result<_>>()?;
    let sheets = book
        .sheets
        .iter()
        .map(|sheet| SheetHead {
            name: sheet.name.clone(),
            rows: sheet.rows,
            columns: sheet.columns,
            head: sheet.head.clone(),
        })
        .collect();
    Ok(Preview {
        encoding: book.encoding,
        delimiter: book.delimiter.clone(),
        sheets,
        tables,
    })
}

pub fn import(
    connection: &Connection,
    source: &Source,
    work: &Path,
    out: &Path,
) -> Result<Vec<ImportedTable>> {
    let book = read::open(connection, source, work)?;
    import_book(
        connection,
        &book,
        &source.name,
        &source.options,
        &source.previous,
        out,
    )
}

pub fn import_sheet_values(
    connection: &Connection,
    source: &SheetValuesSource,
    out: &Path,
) -> Result<Vec<ImportedTable>> {
    let book = read::open_sheet_values(&source.input)?;
    import_book(
        connection,
        &book,
        &source.name,
        &source.options,
        &source.previous,
        out,
    )
}

fn import_book(
    connection: &Connection,
    book: &Workbook,
    name: &str,
    options: &ReadOptions,
    previous: &[ImportedTable],
    out: &Path,
) -> Result<Vec<ImportedTable>> {
    let tables = plan(connection, name, options, previous, book)?;
    // Before the first file is written: a value that does not fit would become empty.
    if let Some(column) = tables
        .iter()
        .flat_map(|table| &table.columns)
        .find(|column| column.invalid > 0)
    {
        let mut error: data2dash_protocol::files::FileError = FileErrorCode::ValuesDoNotFit.into();
        error.column = Some(column.name.clone());
        error.count = Some(column.invalid);
        return Err(JobError::File(error));
    }
    let mut imported = Vec::new();
    for (table, number) in tables.into_iter().zip(1..) {
        let file = format!("t{number}.parquet");
        write(connection, &table, &out.join(&file))?;
        let columns = table
            .columns
            .iter()
            .map(|column| ColumnInfo {
                name: column.name.clone(),
                data_type: column.data_type(),
                canonical_type: canonical(column.column_type, &column.data_type()),
            })
            .collect();
        imported.push(ImportedTable {
            name: table.choice.name.clone(),
            file,
            row_count: table.row_count,
            columns,
            choice: table.choice,
        });
    }
    Ok(imported)
}

fn canonical(column_type: ColumnType, data_type: &str) -> CanonicalType {
    match column_type {
        ColumnType::Text => CanonicalType::Text,
        ColumnType::Integer => CanonicalType::Int64,
        ColumnType::Number if data_type == "DOUBLE" => CanonicalType::Float64,
        ColumnType::Number => CanonicalType::Decimal,
        ColumnType::Boolean => CanonicalType::Boolean,
        ColumnType::Date { .. } => CanonicalType::Date,
        ColumnType::Timestamp { .. } => CanonicalType::Timestamp,
    }
}

fn write(connection: &Connection, table: &Table, path: &Path) -> Result<()> {
    let values: Vec<String> = table
        .columns
        .iter()
        .map(|column| format!("{} AS v{}", column.value(), column.number))
        .collect();
    let columns: Vec<String> = table
        .columns
        .iter()
        .map(|column| format!("{} AS {}", column.converted(), identifier(&column.name)))
        .collect();
    let sql = format!(
        "COPY (SELECT {columns} FROM (SELECT *, {values} FROM {relation} WHERE {rows}))
         TO {path} (FORMAT parquet)",
        columns = columns.join(", "),
        values = values.join(", "),
        relation = table.relation,
        rows = table.rows,
        path = path_literal(path),
    );
    connection.execute_batch(&sql)?;
    Ok(())
}

/// The tables that the user chose, or the detected ones.
fn plan(
    connection: &Connection,
    source_name: &str,
    options: &ReadOptions,
    previous: &[ImportedTable],
    book: &Workbook,
) -> Result<Vec<Table>> {
    let chosen = !options.tables.is_empty();
    let mut choices = if chosen {
        options.tables.clone()
    } else {
        detected(connection, source_name, previous, book)?
    };
    if choices.len() > MAX_TABLES {
        return Err(FileErrorCode::TooManyTables.into());
    }
    let table_names = names::tables(choices.iter().map(|choice| choice.name.clone()));
    for (choice, name) in choices.iter_mut().zip(table_names) {
        choice.name = name;
    }
    choices
        .into_iter()
        .enumerate()
        .map(|(number, choice)| {
            let sheet = book.sheet(choice.sheet.as_deref(), choice.range)?;
            table(connection, sheet, choice, number)
        })
        .collect()
}

/// The detected tables. A replacement takes the names and the chosen types of the tables that had
/// the same place in the old file.
fn detected(
    connection: &Connection,
    source_name: &str,
    previous_tables: &[ImportedTable],
    book: &Workbook,
) -> Result<Vec<TableChoice>> {
    let mut choices = Vec::new();
    let mut number = 0;
    for sheet in &book.sheets {
        let mut previous = previous_tables
            .iter()
            .filter(|table| table.choice.sheet == sheet.name);
        for (place, range) in sheet.blocks.iter().enumerate() {
            let relation = sheet.relation(connection, *range, MAX_TABLES + number)?;
            number += 1;
            let head = rows_of(
                connection,
                &relation,
                *range,
                &filled_rows(*range, range.first_row),
                header::HEAD_ROWS + 1,
            )?;
            let header_row = header::find(&head, *range);
            let name = match (&sheet.name, sheet.blocks.len()) {
                (None, _) => source_name.to_owned(),
                (Some(sheet), 1) => sheet.clone(),
                (Some(sheet), _) if place == 0 => sheet.clone(),
                (Some(sheet), _) => format!("{sheet} ({})", place + 1),
            };
            let mut choice = TableChoice {
                name,
                sheet: sheet.name.clone(),
                range: *range,
                header_row,
                columns: Vec::new(),
            };
            if let Some(old) = previous.next() {
                choice.name.clone_from(&old.name);
                let names = column_names(connection, &relation, &choice)?;
                choice.columns = kept_types(old, range.first_column, &names);
            }
            choices.push(choice);
        }
    }
    Ok(choices)
}

/// The types that the user chose for columns of these names.
fn kept_types(old: &ImportedTable, first_column: u32, names: &[String]) -> Vec<ColumnChoice> {
    let old_name = |column: u32| {
        let place = column.checked_sub(old.choice.range.first_column)?;
        old.columns.get(place as usize).map(|column| &column.name)
    };
    old.choice
        .columns
        .iter()
        .filter_map(|chosen| {
            let name = old_name(chosen.column)?.to_lowercase();
            let place = names.iter().position(|new| new.to_lowercase() == name)?;
            Some(ColumnChoice {
                column: first_column + u32::try_from(place).ok()?,
                column_type: chosen.column_type,
            })
        })
        .collect()
}

/// Rows from `start` to the end of the range that hold at least one value.
fn filled_rows(range: CellRange, start: u32) -> String {
    let values: Vec<String> = (range.first_column..=range.last_column)
        .map(|number| trimmed(&column(number)))
        .collect();
    format!(
        "r BETWEEN {start} AND {} AND coalesce({}) IS NOT NULL",
        range.last_row,
        values.join(", ")
    )
}

type NumberedRow = (u32, Vec<Option<String>>);

fn rows_of(
    connection: &Connection,
    relation: &str,
    range: CellRange,
    condition: &str,
    limit: usize,
) -> Result<Vec<NumberedRow>> {
    let columns: Vec<String> = (range.first_column..=range.last_column)
        .map(column)
        .collect();
    let width = columns.len();
    let mut statement = connection.prepare(&format!(
        "SELECT r, {} FROM {relation} WHERE {condition} ORDER BY r LIMIT {limit}",
        columns.join(", ")
    ))?;
    let rows = statement.query_map([], |row| {
        let values = (1..=width)
            .map(|index| row.get(index))
            .collect::<duckdb::Result<_>>()?;
        Ok((row.get(0)?, values))
    })?;
    Ok(rows.collect::<duckdb::Result<_>>()?)
}

fn column_names(
    connection: &Connection,
    relation: &str,
    choice: &TableChoice,
) -> Result<Vec<String>> {
    let width = (choice.range.last_column - choice.range.first_column + 1) as usize;
    let header = match choice.header_row {
        Some(row) => {
            let condition = format!("r = {row}");
            rows_of(connection, relation, choice.range, &condition, 1)?
                .pop()
                .map(|(_, values)| values)
        }
        None => None,
    };
    let header = header.unwrap_or_else(|| vec![None; width]);
    Ok(names::columns(
        header.into_iter().map(Option::unwrap_or_default),
    ))
}

fn table(
    connection: &Connection,
    sheet: &Sheet,
    choice: TableChoice,
    number: usize,
) -> Result<Table> {
    let range = choice.range;
    if let Some(row) = choice.header_row
        && !(range.first_row..=range.last_row).contains(&row)
    {
        return Err(FileErrorCode::TableChoiceInvalid.into());
    }
    let relation = sheet.relation(connection, range, number)?;
    let start = choice.header_row.map_or(range.first_row, |row| row + 1);
    let rows = filled_rows(range, start);
    let names = column_names(connection, &relation, &choice)?;
    let numbers: Vec<u32> = (range.first_column..=range.last_column).collect();
    let stats = count(connection, &relation, &rows, &numbers)?;
    let mut columns: Vec<Column> = numbers
        .into_iter()
        .zip(names)
        .zip(stats)
        .map(|((number, name), stats)| {
            let chosen = choice.columns.iter().find(|chosen| chosen.column == number);
            let (column_type, issue) = match chosen {
                Some(chosen) => (chosen.column_type, None),
                None => stats.detect(),
            };
            Column {
                number,
                name,
                column_type,
                stats,
                issue,
                invalid: 0,
            }
        })
        .collect();
    count_invalid(connection, &relation, &rows, &mut columns)?;
    let row_count = connection.query_row(
        &format!("SELECT count(*) FROM {relation} WHERE {rows}"),
        [],
        |row| row.get(0),
    )?;
    Ok(Table {
        choice,
        relation,
        rows,
        columns,
        row_count,
    })
}

fn count(
    connection: &Connection,
    relation: &str,
    rows: &str,
    numbers: &[u32],
) -> Result<Vec<Stats>> {
    let mut all = Vec::with_capacity(numbers.len());
    for batch in numbers.chunks(BATCH) {
        let values: Vec<String> = batch
            .iter()
            .map(|number| format!("{} AS v{number}", trimmed(&column(*number))))
            .collect();
        let aggregates: Vec<String> = batch
            .iter()
            .flat_map(|number| Stats::aggregates(&format!("v{number}")))
            .collect();
        let sql = format!(
            "SELECT {} FROM (SELECT {} FROM {relation} WHERE {rows})",
            aggregates.join(", "),
            values.join(", "),
        );
        let counts: Vec<u64> = connection.query_row(&sql, [], |row| {
            (0..aggregates.len()).map(|index| row.get(index)).collect()
        })?;
        let (counts, _) = counts.as_chunks::<{ Stats::COUNTS }>();
        all.extend(counts.iter().map(|counts| Stats::from_counts(*counts)));
    }
    Ok(all)
}

/// How many values of each column do not fit its type.
fn count_invalid(
    connection: &Connection,
    relation: &str,
    rows: &str,
    columns: &mut [Column],
) -> Result<()> {
    let mut typed: Vec<&mut Column> = columns
        .iter_mut()
        .filter(|column| column.column_type != ColumnType::Text)
        .collect();
    for batch in typed.chunks_mut(BATCH) {
        let values: Vec<String> = batch
            .iter()
            .map(|column| format!("{} AS v{}", column.value(), column.number))
            .collect();
        let counts: Vec<String> = batch
            .iter()
            .map(|column| {
                format!(
                    "count(*) FILTER (WHERE v{} IS NOT NULL AND ({}) IS NULL)",
                    column.number,
                    column.converted()
                )
            })
            .collect();
        let sql = format!(
            "SELECT {} FROM (SELECT *, {} FROM {relation} WHERE {rows})",
            counts.join(", "),
            values.join(", "),
        );
        let found: Vec<u64> = connection.query_row(&sql, [], |row| {
            (0..counts.len()).map(|index| row.get(index)).collect()
        })?;
        for (column, invalid) in batch.iter_mut().zip(found) {
            column.invalid = invalid;
        }
    }
    Ok(())
}

fn examples(connection: &Connection, table: &Table, column: &Column) -> Result<Vec<String>> {
    if column.invalid == 0 {
        return Ok(Vec::new());
    }
    let value = format!("v{}", column.number);
    let mut statement = connection.prepare(&format!(
        "SELECT {value} FROM (SELECT *, {} AS {value} FROM {} WHERE {})
         WHERE {value} IS NOT NULL AND ({}) IS NULL LIMIT {MAX_EXAMPLES}",
        column.value(),
        table.relation,
        table.rows,
        column.converted(),
    ))?;
    let found = statement.query_map([], |row| row.get(0))?;
    Ok(found.collect::<duckdb::Result<_>>()?)
}

fn table_preview(connection: &Connection, table: &Table) -> Result<TablePreview> {
    let sample = rows_of(
        connection,
        &table.relation,
        table.choice.range,
        &table.rows,
        SAMPLE_ROWS,
    )?;
    let columns = table
        .columns
        .iter()
        .map(|column| {
            Ok(ColumnPreview {
                column: column.number,
                name: column.name.clone(),
                data_type: column.data_type(),
                column_type: Some(column.column_type),
                issue: column.issue,
                invalid_count: column.invalid,
                invalid_examples: examples(connection, table, column)?,
            })
        })
        .collect::<Result<_>>()?;
    Ok(TablePreview {
        name: table.choice.name.clone(),
        sheet: table.choice.sheet.clone(),
        range: table.choice.range,
        header_row: table.choice.header_row,
        row_count: table.row_count,
        columns,
        sample: sample.into_iter().map(|(_, values)| values).collect(),
    })
}
