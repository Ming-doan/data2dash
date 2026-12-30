//! CSV, TSV and Excel files as sheets of texts in DuckDB.

mod csv_file;
pub mod sheet_values;
mod split;
mod text;
mod xlsx;

use data2dash_protocol::{
    files::{CellRange, FileErrorCode, FileFormat, TextEncoding},
    worker::Source,
};
use duckdb::Connection;

use crate::{
    error::{JobError, Result},
    limits::MAX_COLUMNS,
};

/// Rows and columns of the top left corner of a sheet that the preview shows.
const HEAD_ROWS: u32 = 20;
const HEAD_COLUMNS: u32 = 30;

pub struct Sheet {
    /// `None` for CSV and TSV.
    pub name: Option<String>,
    pub rows: u32,
    pub columns: u32,
    pub head: Vec<Vec<Option<String>>>,
    /// The tables that the fixed rules find.
    pub blocks: Vec<CellRange>,
    cells: Option<Vec<xlsx::Cell>>,
}

pub struct Workbook {
    pub encoding: Option<TextEncoding>,
    pub delimiter: Option<String>,
    pub sheets: Vec<Sheet>,
}

pub fn open(connection: &Connection, source: &Source, work: &std::path::Path) -> Result<Workbook> {
    match source.format {
        FileFormat::Csv | FileFormat::Tsv => csv_file::open(connection, source, work),
        FileFormat::Excel => xlsx::open(&source.input),
        FileFormat::Parquet | FileFormat::Sqlite => Err(FileErrorCode::UnsupportedFormat.into()),
    }
}

pub fn open_sheet_values(path: &std::path::Path) -> Result<Workbook> {
    sheet_values::open(path)
}

impl Workbook {
    /// The sheet of a table that the user chose, with its range checked.
    pub fn sheet(&self, name: Option<&str>, range: CellRange) -> Result<&Sheet> {
        let sheet = self
            .sheets
            .iter()
            .find(|sheet| sheet.name.as_deref() == name)
            .ok_or_else(invalid)?;
        let inside = range.first_row >= 1
            && range.first_column >= 1
            && range.first_row <= range.last_row
            && range.first_column <= range.last_column
            && range.last_row <= sheet.rows
            && range.last_column <= sheet.columns
            && range.last_column - range.first_column < MAX_COLUMNS;
        if inside { Ok(sheet) } else { Err(invalid()) }
    }
}

fn invalid() -> JobError {
    FileErrorCode::TableChoiceInvalid.into()
}

impl Sheet {
    /// A relation with the number of the row in `r`, and the columns of the range as `c<number>`.
    /// Rows keep their order. `number` tells the tables of one job apart.
    pub fn relation(
        &self,
        connection: &Connection,
        range: CellRange,
        number: usize,
    ) -> Result<String> {
        match &self.cells {
            // The loaded file has all of its columns already.
            None => Ok(csv_file::RELATION.to_owned()),
            Some(cells) => xlsx::load(connection, cells, range, number),
        }
    }
}

/// Column `number` of a relation, counted from 1.
pub fn column(number: u32) -> String {
    format!("c{number}")
}
