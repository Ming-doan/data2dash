//! Downloaded spreadsheet cell values (e.g. from Google Sheets) converted into the same
//! `Workbook` / `Sheet` representation as Excel files.

use std::{fs::File, io::BufReader, path::Path};

use data2dash_protocol::files::{CellRange, FileErrorCode};
use serde::Deserialize;

use super::{Workbook, xlsx};
use crate::{
    error::Result,
    limits::{MAX_CELLS, MAX_COLUMNS, MAX_ROWS, MAX_SHEETS, MAX_TABLES},
};

#[derive(Deserialize)]
struct WorkbookJson {
    sheets: Vec<SheetJson>,
}

#[derive(Deserialize)]
struct SheetJson {
    name: String,
    rows: Vec<Vec<Option<String>>>,
}

pub fn open(path: &Path) -> Result<Workbook> {
    let file = BufReader::new(File::open(path)?);
    let data: WorkbookJson =
        serde_json::from_reader(file).map_err(|_| FileErrorCode::FileCorrupted)?;
    if data.sheets.len() > MAX_SHEETS {
        return Err(FileErrorCode::TooManySheets.into());
    }

    let mut sheets = Vec::new();
    let mut cell_count = 0usize;
    let mut table_count = 0usize;

    for raw_sheet in data.sheets {
        if u64::try_from(raw_sheet.rows.len()).unwrap_or(u64::MAX) > MAX_ROWS {
            return Err(FileErrorCode::TooManyRows.into());
        }
        let mut cells = Vec::new();
        for (row_idx, row) in raw_sheet.rows.into_iter().enumerate() {
            if u64::try_from(row.len()).unwrap_or(u64::MAX) > u64::from(MAX_COLUMNS) {
                return Err(FileErrorCode::TooManyColumns.into());
            }
            let row_num = u32::try_from(row_idx + 1).map_err(|_| FileErrorCode::TooManyRows)?;
            for (col_idx, cell) in row.into_iter().enumerate() {
                let Some(value) = cell.filter(|text| !text.trim().is_empty()) else {
                    continue;
                };
                if cell_count >= MAX_CELLS {
                    return Err(FileErrorCode::TooManyRows.into());
                }
                cell_count += 1;
                let col_num =
                    u32::try_from(col_idx + 1).map_err(|_| FileErrorCode::TooManyColumns)?;
                cells.push(xlsx::Cell {
                    row: row_num,
                    column: col_num,
                    value,
                });
            }
        }
        if cells.is_empty() {
            continue;
        }
        let sheet = xlsx::sheet(raw_sheet.name, cells);
        let too_wide = |block: &CellRange| block.last_column - block.first_column >= MAX_COLUMNS;
        if sheet.blocks.iter().any(too_wide) {
            return Err(FileErrorCode::TooManyColumns.into());
        }
        table_count += sheet.blocks.len();
        if table_count > MAX_TABLES {
            return Err(FileErrorCode::TooManyTables.into());
        }
        sheets.push(sheet);
    }

    if sheets.is_empty() {
        return Err(FileErrorCode::FileEmpty.into());
    }

    Ok(Workbook {
        encoding: None,
        delimiter: None,
        sheets,
    })
}
