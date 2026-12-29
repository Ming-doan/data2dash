//! Uploaded files: how the server passes them to the runner, and what the runner says about them.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::request::{Never, Request};

pub const MAX_FILE_BYTES: u64 = 200 * 1024 * 1024;
/// The browser cuts a file into pieces of this size. Cloudflare refuses requests over 100 MB.
pub const PIECE_BYTES: u64 = 8 * 1024 * 1024;
pub const MAX_FILE_NAME_BYTES: usize = 255;
/// The preview of one file as JSON.
pub const MAX_PREVIEW_BYTES: usize = 8 * 1024 * 1024;

/// How many pieces a file of this size has.
#[must_use]
pub const fn piece_count(size: u64) -> u64 {
    size.div_ceil(PIECE_BYTES)
}

/// The size of one piece, or `None` when the file has no piece with this index.
#[must_use]
pub const fn piece_len(size: u64, index: u32) -> Option<u64> {
    let index = index as u64;
    if index >= piece_count(size) {
        return None;
    }
    let left = size - index * PIECE_BYTES;
    Some(if left < PIECE_BYTES {
        left
    } else {
        PIECE_BYTES
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub enum FileFormat {
    Csv,
    Tsv,
    Excel,
    Parquet,
    Sqlite,
}

impl FileFormat {
    /// The format that the name of a file says. The name is never used as a path.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        let (_, extension) = name.rsplit_once('.')?;
        match extension.to_ascii_lowercase().as_str() {
            "csv" => Some(Self::Csv),
            "tsv" => Some(Self::Tsv),
            "xlsx" => Some(Self::Excel),
            "parquet" => Some(Self::Parquet),
            "sqlite" | "sqlite3" | "db" => Some(Self::Sqlite),
            _ => None,
        }
    }

    /// The name of the kept original in the folder of the file.
    #[must_use]
    pub const fn original_name(self) -> &'static str {
        match self {
            Self::Csv => "original.csv",
            Self::Tsv => "original.tsv",
            Self::Excel => "original.xlsx",
            Self::Parquet => "original.parquet",
            Self::Sqlite => "original.sqlite",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub enum TextEncoding {
    Utf8,
    Utf16Le,
    Utf16Be,
    Windows1258,
}

/// Which of the two numbers of a date such as `01/02/2026` is the day.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub enum DateOrder {
    /// Day first. Dates that start with the year are read too.
    Dmy,
    /// Month first. Dates that start with the year are read too.
    Mdy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub enum ColumnType {
    Text,
    Integer,
    Number,
    Boolean,
    Date { order: DateOrder },
    Timestamp { order: DateOrder },
}

/// A block of cells. Rows and columns count from 1, and both ends belong to the block.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct CellRange {
    pub first_row: u32,
    pub last_row: u32,
    pub first_column: u32,
    pub last_column: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct ColumnChoice {
    /// The column of the sheet, counted from 1.
    pub column: u32,
    #[serde(rename = "type")]
    pub column_type: ColumnType,
}

/// One table as the user wants it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct TableChoice {
    pub name: String,
    /// Only for Excel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sheet: Option<String>,
    pub range: CellRange,
    /// The row with the names of the columns, or `None` when the table has none. The data starts
    /// below it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header_row: Option<u32>,
    /// Types that the user chose. The other columns get the detected type.
    #[serde(default)]
    pub columns: Vec<ColumnChoice>,
}

/// How to read a file. A part that is left out is detected.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct ReadOptions {
    /// One character. Only for CSV and TSV.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delimiter: Option<String>,
    /// Only for CSV and TSV.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encoding: Option<TextEncoding>,
    /// Empty means the detected tables.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tables: Vec<TableChoice>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub enum ColumnIssue {
    /// The column has dates in several formats that do not fit one order.
    MixedDates,
    /// Every date can be read with the day first and with the month first.
    AmbiguousDates,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct ColumnPreview {
    pub column: u32,
    pub name: String,
    /// The type of the column after the import, as DuckDB names it.
    pub data_type: String,
    /// `None` when the type comes from the file and cannot be changed.
    #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
    pub column_type: Option<ColumnType>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issue: Option<ColumnIssue>,
    /// Values that do not fit a chosen type. The import is refused while there are any.
    pub invalid_count: u64,
    pub invalid_examples: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct TablePreview {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sheet: Option<String>,
    pub range: CellRange,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header_row: Option<u32>,
    pub row_count: u64,
    pub columns: Vec<ColumnPreview>,
    /// The first rows, as the text in the file.
    pub sample: Vec<Vec<Option<String>>>,
}

/// The top left corner of a sheet, so that the user can choose a range and a header row.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct SheetHead {
    /// `None` for CSV and TSV.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub rows: u32,
    pub columns: u32,
    pub head: Vec<Vec<Option<String>>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct Preview {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encoding: Option<TextEncoding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delimiter: Option<String>,
    pub sheets: Vec<SheetHead>,
    pub tables: Vec<TablePreview>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub enum FileErrorCode {
    FileCorrupted,
    FileEmpty,
    UnsupportedFormat,
    EncodingInvalid,
    TooManyRows,
    TooManyColumns,
    TooManySheets,
    TooManyTables,
    UnpackedTooLarge,
    ValuesDoNotFit,
    TableChoiceInvalid,
    WorkerTimeout,
    WorkerOutOfMemory,
    WorkerFailed,
    Interrupted,
}

impl FileErrorCode {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::FileCorrupted => "file_corrupted",
            Self::FileEmpty => "file_empty",
            Self::UnsupportedFormat => "unsupported_format",
            Self::EncodingInvalid => "encoding_invalid",
            Self::TooManyRows => "too_many_rows",
            Self::TooManyColumns => "too_many_columns",
            Self::TooManySheets => "too_many_sheets",
            Self::TooManyTables => "too_many_tables",
            Self::UnpackedTooLarge => "unpacked_too_large",
            Self::ValuesDoNotFit => "values_do_not_fit",
            Self::TableChoiceInvalid => "table_choice_invalid",
            Self::WorkerTimeout => "worker_timeout",
            Self::WorkerOutOfMemory => "worker_out_of_memory",
            Self::WorkerFailed => "worker_failed",
            Self::Interrupted => "interrupted",
        }
    }
}

/// Why a preview or an import failed. It holds no value of the file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct FileError {
    pub code: FileErrorCode,
    /// The column of `values_do_not_fit`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub column: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<u64>,
}

impl From<FileErrorCode> for FileError {
    fn from(code: FileErrorCode) -> Self {
        Self {
            code,
            column: None,
            count: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub enum FileStatus {
    Uploading,
    Uploaded,
    Previewing,
    Previewed,
    Importing,
    Ready,
    Failed,
}

/// A piece that the runner has stored.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct Piece {
    pub index: u32,
    /// SHA-256 in lower case hexadecimal. A browser that continues an upload compares it.
    pub sha256: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct FileState {
    pub file_id: Uuid,
    pub name: String,
    pub format: FileFormat,
    pub size: u64,
    pub piece_bytes: u64,
    pub pieces: Vec<Piece>,
    pub status: FileStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<FileError>,
}

/// Starts an upload, or continues the unfinished one with the same name and size.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreateFile {
    pub idempotency_key: Uuid,
    pub project_id: Uuid,
    pub name: String,
    pub size: u64,
}

impl Request for CreateFile {
    const KIND: &'static str = "files.create";
    type Event = Never;
    type Answer = FileState;

    fn idempotency_key(&self) -> Option<Uuid> {
        Some(self.idempotency_key)
    }
}

/// The preview follows as data, as JSON of [`Preview`], because it can be larger than a message.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GetFile {
    pub project_id: Uuid,
    pub file_id: Uuid,
}

impl Request for GetFile {
    const KIND: &'static str = "files.get";
    type Event = Never;
    type Answer = FileState;

    fn idempotency_key(&self) -> Option<Uuid> {
        None
    }
}

/// The bytes of the piece are the input of the request.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PutPiece {
    pub project_id: Uuid,
    pub file_id: Uuid,
    pub index: u32,
    pub sha256: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PutPieceAnswer {}

impl Request for PutPiece {
    const KIND: &'static str = "files.put_piece";
    type Event = Never;
    type Answer = PutPieceAnswer;

    /// A piece may be sent again at any time, and its input must be read then too. So the first
    /// answer must not be given again.
    fn idempotency_key(&self) -> Option<Uuid> {
        None
    }
}

/// Starts to read the file. `get` tells when it is done.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PreviewFile {
    pub idempotency_key: Uuid,
    pub project_id: Uuid,
    pub file_id: Uuid,
    pub options: ReadOptions,
    /// The file that this one is going to replace. Its names of tables and chosen types are kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaces: Option<Uuid>,
}

impl Request for PreviewFile {
    const KIND: &'static str = "files.preview";
    type Event = Never;
    type Answer = FileState;

    fn idempotency_key(&self) -> Option<Uuid> {
        Some(self.idempotency_key)
    }
}

/// Starts to convert the file to Parquet. `get` tells when it is done.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ImportFile {
    pub idempotency_key: Uuid,
    pub project_id: Uuid,
    pub file_id: Uuid,
    pub options: ReadOptions,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaces: Option<Uuid>,
}

impl Request for ImportFile {
    const KIND: &'static str = "files.import";
    type Event = Never;
    type Answer = FileState;

    fn idempotency_key(&self) -> Option<Uuid> {
        Some(self.idempotency_key)
    }
}

/// Removes a file that no source uses.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DeleteFile {
    pub idempotency_key: Uuid,
    pub project_id: Uuid,
    pub file_id: Uuid,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeleteFileAnswer {}

impl Request for DeleteFile {
    const KIND: &'static str = "files.delete";
    type Event = Never;
    type Answer = DeleteFileAnswer;

    fn idempotency_key(&self) -> Option<Uuid> {
        Some(self.idempotency_key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_piece_holds_the_rest() {
        assert_eq!(piece_count(0), 0);
        assert_eq!(piece_len(0, 0), None);
        assert_eq!(piece_len(PIECE_BYTES, 0), Some(PIECE_BYTES));
        assert_eq!(piece_len(PIECE_BYTES, 1), None);
        assert_eq!(piece_len(PIECE_BYTES + 1, 1), Some(1));
        assert_eq!(piece_count(MAX_FILE_BYTES), 25);
    }

    #[test]
    fn only_supported_formats_are_read() {
        assert_eq!(FileFormat::from_name("Sales.CSV"), Some(FileFormat::Csv));
        assert_eq!(FileFormat::from_name("a.b.xlsx"), Some(FileFormat::Excel));
        assert_eq!(
            FileFormat::from_name("warehouse.sqlite"),
            Some(FileFormat::Sqlite)
        );
        assert_eq!(
            FileFormat::from_name("app.SQLITE3"),
            Some(FileFormat::Sqlite)
        );
        assert_eq!(FileFormat::from_name("local.db"), Some(FileFormat::Sqlite));
        for name in ["old.xls", "macro.xlsm", "noextension", "data.json"] {
            assert_eq!(FileFormat::from_name(name), None, "{name}");
        }
    }
}
