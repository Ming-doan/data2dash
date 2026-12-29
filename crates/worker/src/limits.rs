//! What a file of a stranger may hold at most. Time and memory are limited by the runner too.

/// Unpacked size of the parts of an Excel file.
pub const MAX_UNPACKED_BYTES: u64 = 1024 * 1024 * 1024;
/// Unpacked size of the columns of a Parquet file, which DuckDB reads in parts.
pub const MAX_PARQUET_BYTES: u64 = 4 * 1024 * 1024 * 1024;
pub const MAX_ZIP_ENTRIES: usize = 10_000;
pub const MAX_ROWS: u64 = 10_000_000;
pub const MAX_COLUMNS: u32 = 1_000;
pub const MAX_SHEETS: usize = 50;
pub const MAX_TABLES: usize = 100;
/// Cells with a value in all sheets of an Excel file. They are held in memory.
pub const MAX_CELLS: usize = 5_000_000;
pub const MAX_LINE_BYTES: usize = 8 * 1024 * 1024;
