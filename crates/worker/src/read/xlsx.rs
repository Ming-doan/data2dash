//! Excel files, read by calamine. The parts of the zip are unpacked and counted first, because a
//! small file can hold very much, and cells are read one by one, because a sheet can claim to be
//! far larger than the values that it holds.

use std::{fs::File, io::BufReader, path::Path};

use calamine::{DataRef, ExcelDateTime, Reader, SheetType, Xlsx};
use data2dash_protocol::files::{CellRange, FileErrorCode};
use duckdb::{Connection, appender_params_from_iter};
use zip::ZipArchive;

use super::{HEAD_COLUMNS, HEAD_ROWS, Sheet, Workbook, column, split};
use crate::{
    error::Result,
    limits::{
        MAX_CELLS, MAX_COLUMNS, MAX_ROWS, MAX_SHEETS, MAX_TABLES, MAX_UNPACKED_BYTES,
        MAX_ZIP_ENTRIES,
    },
};

pub(crate) struct Cell {
    pub(crate) row: u32,
    pub(crate) column: u32,
    pub(crate) value: String,
}

pub fn open(path: &Path) -> Result<Workbook> {
    check_zip(path)?;
    let file = BufReader::new(File::open(path)?);
    let mut book: Xlsx<_> = Xlsx::new(file).map_err(|_| FileErrorCode::FileCorrupted)?;
    let names: Vec<String> = book
        .sheets_metadata()
        .iter()
        .filter(|sheet| sheet.typ == SheetType::WorkSheet)
        .map(|sheet| sheet.name.clone())
        .collect();
    if names.len() > MAX_SHEETS {
        return Err(FileErrorCode::TooManySheets.into());
    }
    let mut sheets = Vec::new();
    let (mut count, mut tables) = (0, 0);
    for name in names {
        let cells = read_sheet(&mut book, &name, MAX_CELLS - count)?;
        count += cells.len();
        if cells.is_empty() {
            continue;
        }
        let sheet = sheet(name, cells);
        let too_wide = |block: &CellRange| block.last_column - block.first_column >= MAX_COLUMNS;
        if sheet.blocks.iter().any(too_wide) {
            return Err(FileErrorCode::TooManyColumns.into());
        }
        tables += sheet.blocks.len();
        if tables > MAX_TABLES {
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

/// Unpacks every part and counts, because the sizes that the zip states can be false.
fn check_zip(path: &Path) -> Result<()> {
    let corrupted = |_| FileErrorCode::FileCorrupted;
    let file = BufReader::new(File::open(path)?);
    let mut zip = ZipArchive::new(file).map_err(corrupted)?;
    if zip.len() > MAX_ZIP_ENTRIES {
        return Err(FileErrorCode::UnpackedTooLarge.into());
    }
    let mut left = MAX_UNPACKED_BYTES;
    for index in 0..zip.len() {
        let part = zip.by_index(index).map_err(corrupted)?;
        // Excel reads the names of parts without regard to case.
        if part
            .name_raw()
            .to_ascii_lowercase()
            .ends_with(b"vbaproject.bin")
        {
            return Err(FileErrorCode::UnsupportedFormat.into());
        }
        let size = std::io::copy(&mut part_reader(part, left), &mut std::io::sink())
            .map_err(|_| FileErrorCode::FileCorrupted)?;
        left = left
            .checked_sub(size)
            .ok_or(FileErrorCode::UnpackedTooLarge)?;
    }
    Ok(())
}

/// Stops one byte after the limit, so that too much is seen and not unpacked further.
fn part_reader<R: std::io::Read>(part: R, left: u64) -> std::io::Take<R> {
    part.take(left + 1)
}

fn read_sheet(book: &mut Xlsx<BufReader<File>>, name: &str, limit: usize) -> Result<Vec<Cell>> {
    let mut reader = book
        .worksheet_cells_reader(name)
        .map_err(|_| FileErrorCode::FileCorrupted)?;
    let mut cells = Vec::new();
    while let Some(cell) = reader
        .next_cell()
        .map_err(|_| FileErrorCode::FileCorrupted)?
    {
        let Some(value) = text(cell.get_value()) else {
            continue;
        };
        let (row, column) = cell.get_position();
        if u64::from(row) >= MAX_ROWS || cells.len() >= limit {
            return Err(FileErrorCode::TooManyRows.into());
        }
        cells.push(Cell {
            row: row + 1,
            column: column + 1,
            value,
        });
    }
    // The order of the cells in the file is not fixed.
    cells.sort_unstable_by_key(|cell| (cell.row, cell.column));
    Ok(cells)
}

/// The value of a cell as a text, as it would stand in a CSV file.
fn text(value: &DataRef<'_>) -> Option<String> {
    let text = match value {
        DataRef::Empty | DataRef::Error(_) => return None,
        DataRef::String(text) | DataRef::DateTimeIso(text) | DataRef::DurationIso(text) => {
            text.clone()
        }
        DataRef::SharedString(text) => (*text).to_owned(),
        DataRef::Int(number) => number.to_string(),
        DataRef::Float(number) => number.to_string(),
        DataRef::Bool(truth) => truth.to_string(),
        DataRef::DateTime(time) => date_time(time),
    };
    (!text.trim().is_empty()).then_some(text)
}

fn date_time(value: &ExcelDateTime) -> String {
    if value.is_duration() {
        // A length of time, such as 36:00:00, is no date.
        let seconds = (value.as_f64() * 86_400.0).round() as i64;
        let (hours, minutes) = (seconds / 3600, seconds % 3600 / 60);
        return format!("{hours}:{minutes:02}:{:02}", seconds % 60);
    }
    let (year, month, day, hour, minute, second, milli) = value.to_ymd_hms_milli();
    let time = match (hour, minute, second, milli) {
        (0, 0, 0, 0) => String::new(),
        (_, _, _, 0) => format!(" {hour:02}:{minute:02}:{second:02}"),
        _ => format!(" {hour:02}:{minute:02}:{second:02}.{milli:03}"),
    };
    format!("{year:04}-{month:02}-{day:02}{time}")
}

pub(crate) fn sheet(name: String, cells: Vec<Cell>) -> Sheet {
    let rows = cells.iter().map(|cell| cell.row).max().unwrap_or(0);
    let columns = cells.iter().map(|cell| cell.column).max().unwrap_or(0);
    let mut head =
        vec![vec![None; columns.min(HEAD_COLUMNS) as usize]; rows.min(HEAD_ROWS) as usize];
    for cell in cells.iter().take_while(|cell| cell.row <= HEAD_ROWS) {
        if cell.column <= HEAD_COLUMNS {
            head[cell.row as usize - 1][cell.column as usize - 1] = Some(cell.value.clone());
        }
    }
    let all = split::blocks(cells.iter().map(|cell| (cell.row, cell.column)).collect());
    // A single row is a title or a note. A sheet with nothing else is still a table.
    let mut blocks: Vec<CellRange> = all
        .iter()
        .copied()
        .filter(|block| block.last_row > block.first_row)
        .collect();
    if blocks.is_empty() {
        blocks = all;
    }
    Sheet {
        name: Some(name),
        rows,
        columns,
        head,
        blocks,
        cells: Some(cells),
    }
}

/// Puts the cells of one range into a table.
pub fn load(
    connection: &Connection,
    cells: &[Cell],
    range: CellRange,
    number: usize,
) -> Result<String> {
    let relation = format!("b{number}");
    let columns: Vec<String> = (range.first_column..=range.last_column)
        .map(|number| format!("{} VARCHAR", column(number)))
        .collect();
    connection.execute_batch(&format!(
        "CREATE TEMP TABLE {relation} (r BIGINT, {})",
        columns.join(", ")
    ))?;
    let mut appender = connection.appender(&relation)?;
    let start = cells.partition_point(|cell| cell.row < range.first_row);
    let width = columns.len();
    for row in cells[start..].chunk_by(|left, right| left.row == right.row) {
        if row[0].row > range.last_row {
            break;
        }
        let mut values: Vec<Option<&str>> = vec![None; width];
        for cell in row {
            if (range.first_column..=range.last_column).contains(&cell.column) {
                values[(cell.column - range.first_column) as usize] = Some(&cell.value);
            }
        }
        let number = i64::from(row[0].row);
        let number: &dyn duckdb::ToSql = &number;
        let values = values.iter().map(|value| value as &dyn duckdb::ToSql);
        appender.append_row(appender_params_from_iter(
            std::iter::once(number).chain(values),
        ))?;
    }
    appender.flush()?;
    Ok(relation)
}
