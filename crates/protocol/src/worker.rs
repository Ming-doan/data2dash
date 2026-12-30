//! What the runner and its worker process say to each other: one job as JSON on the standard input
//! of the worker, and one reply as JSON on its standard output. The paths are chosen by the runner
//! and never come from a user.

use std::{fmt, path::PathBuf};

use serde::{
    Deserialize, Deserializer, Serialize,
    de::{self, MapAccess, Visitor},
};

use crate::{
    files::{FileError, FileFormat, Preview, ReadOptions, TableChoice},
    sources::{CanonicalType, DiscoveredTable, ErrorPosition, SourceWarning},
};

/// A converted table of a file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TableFile {
    pub name: String,
    pub path: PathBuf,
}

/// A bound value of a query.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub enum Param {
    Null,
    Boolean(bool),
    Int64(i64),
    Float64(f64),
    Decimal(String),
    Text(String),
    #[serde(with = "crate::queries::iso_date")]
    Date(time::Date),
    Timestamp(String),
    Bytes(Vec<u8>),
}

impl fmt::Debug for Param {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let kind = match self {
            Self::Null => return f.write_str("Param::Null"),
            Self::Boolean(_) => "Boolean",
            Self::Int64(_) => "Int64",
            Self::Float64(_) => "Float64",
            Self::Decimal(_) => "Decimal",
            Self::Text(_) => "Text",
            Self::Date(_) => "Date",
            Self::Timestamp(_) => "Timestamp",
            Self::Bytes(_) => "Bytes",
        };
        write!(f, "Param::{kind}([REDACTED])")
    }
}

/// An uploaded file and how to read it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Source {
    pub input: PathBuf,
    pub format: FileFormat,
    /// The name of a table of a file that has no sheets.
    pub name: String,
    pub options: ReadOptions,
    /// The tables of the file that this one replaces. Their names and chosen types are kept.
    pub previous: Vec<ImportedTable>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "job", rename_all = "snake_case")]
pub enum Job {
    /// Reads a file and tells which tables it would give.
    Preview(Source),
    /// Writes one Parquet file for each table into `out`.
    Import { source: Source, out: PathBuf },
    /// One page of a converted table.
    Page {
        table: TableFile,
        offset: u64,
        limit: u32,
        /// Columns, and whether each is descending.
        sort: Vec<(String, bool)>,
    },
    /// SQL over converted tables. Each table is a view with its name.
    Query {
        tables: Vec<TableFile>,
        sql: String,
        params: Vec<Param>,
    },
    /// Verifies that a SQLite file can be opened and read safely.
    SqliteTest {
        path: PathBuf,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        sidecars: Vec<PathBuf>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_id: Option<(u64, u64)>,
        timeout_ms: u64,
    },
    /// Reads tables, views, columns, indexes, and foreign keys from a SQLite file.
    SqliteDiscover {
        path: PathBuf,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        sidecars: Vec<PathBuf>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_id: Option<(u64, u64)>,
        timeout_ms: u64,
    },
    /// Reads one sorted/paginated preview page from a SQLite table or view.
    SqlitePage {
        path: PathBuf,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        sidecars: Vec<PathBuf>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_id: Option<(u64, u64)>,
        table: String,
        offset: u64,
        limit: u32,
        sort: Vec<(String, bool)>,
        timeout_ms: u64,
    },
    /// Runs a checked read-only SQL query against a SQLite file.
    SqliteQuery {
        path: PathBuf,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        sidecars: Vec<PathBuf>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_id: Option<(u64, u64)>,
        sql: String,
        params: Vec<Param>,
        timeout_ms: u64,
    },
}

impl Job {
    /// Returns `true` when this job streams NDJSON lines on stdout instead of one JSON [`Reply`].
    #[must_use]
    pub const fn is_streaming(&self) -> bool {
        matches!(
            self,
            Self::Page { .. }
                | Self::Query { .. }
                | Self::SqlitePage { .. }
                | Self::SqliteQuery { .. }
        )
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct JobRequest {
    /// The only folder that the worker may write to.
    pub work: PathBuf,
    /// Memory that DuckDB may use.
    pub memory_bytes: u64,
    #[serde(flatten)]
    pub job: Job,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ColumnInfo {
    pub name: String,
    pub data_type: String,
    pub canonical_type: CanonicalType,
}

/// A table that an import wrote.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportedTable {
    pub name: String,
    /// The name of the Parquet file in the output folder.
    pub file: String,
    pub row_count: u64,
    pub columns: Vec<ColumnInfo>,
    /// How it was read, so that a replacement can be read in the same way.
    pub choice: TableChoice,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rows {
    pub columns: Vec<ColumnInfo>,
    /// Each value as text, so that no number loses precision.
    pub rows: Vec<Vec<Option<String>>>,
    pub bytes: u64,
    pub cut: Option<Cut>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Cut {
    Rows,
    Bytes,
}

/// A dynamically-typed cell returned by SQLite.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum SqliteCell {
    Null,
    Int64(i64),
    Float64(f64),
    Text(String),
    Bytes(#[serde(with = "base64_vec")] Vec<u8>),
}

mod base64_vec {
    use base64::{Engine as _, prelude::BASE64_STANDARD};
    use serde::{Deserialize, Deserializer, Serializer, de};

    pub fn serialize<S: Serializer>(bytes: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&BASE64_STANDARD.encode(bytes))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<u8>, D::Error> {
        let encoded = String::deserialize(deserializer)?;
        BASE64_STANDARD.decode(encoded).map_err(de::Error::custom)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SqliteRows {
    pub columns: Vec<ColumnInfo>,
    pub rows: Vec<Vec<SqliteCell>>,
    pub bytes: u64,
    pub cut: Option<Cut>,
    pub has_more: bool,
    pub row_estimate: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SqliteTestInfo {
    pub sqlite_version: String,
    pub wal_without_sidecars: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SqliteDiscovery {
    pub tables: Vec<DiscoveredTable>,
    pub warnings: Vec<SourceWarning>,
    pub wal_without_sidecars: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SqliteErrorKind {
    NotSqlite,
    Encrypted,
    Truncated,
    Damaged,
    WalMissingSidecar,
    Busy,
    TableNotFound,
    InvalidConfig,
    SyntaxError,
    ReadOnlyViolation,
    Timeout,
    OutOfMemory,
    TooLarge,
    RowTooLarge,
    ValueError,
    PathNotAllowed,
}

/// Classification of non-file DuckDB query errors streamed from the worker.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QueryErrorKind {
    #[default]
    Syntax,
    Value,
    RowTooLarge,
    Unsupported,
}

/// Maximum size in bytes of a single NDJSON line emitted by a streaming query worker.
pub const MAX_STREAM_LINE_BYTES: usize = 32 * 1024 * 1024;
/// Maximum size in bytes of a worker stream header or end control line.
pub const MAX_STREAM_CONTROL_LINE_BYTES: usize = 512 * 1024;

/// First line emitted by a streaming query or preview job when result columns are determined.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StreamHeader {
    pub columns: Vec<ColumnInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub row_estimate: Option<u64>,
}

/// Final control line emitted by a streaming query job after rows or upon failure.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "end", rename_all = "snake_case")]
pub enum StreamEnd {
    Ok {},
    QueryError {
        message: String,
        #[serde(default)]
        kind: QueryErrorKind,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        position: Option<ErrorPosition>,
    },
    FileError {
        error: FileError,
    },
    SqliteError {
        error: SqliteError,
    },
}

impl<'de> Deserialize<'de> for StreamEnd {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct StreamEndVisitor;

        impl<'de> Visitor<'de> for StreamEndVisitor {
            type Value = StreamEnd;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a worker stream end object")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                #[derive(Clone, Copy, PartialEq, Eq)]
                enum KindTag {
                    Ok,
                    QueryError,
                    FileError,
                    SqliteError,
                }

                let mut tag: Option<KindTag> = None;
                let mut message: Option<String> = None;
                let mut kind: Option<QueryErrorKind> = None;
                let mut position: Option<Option<ErrorPosition>> = None;
                let mut raw_error: Option<Box<serde_json::value::RawValue>> = None;

                while let Some(key) = map.next_key::<String>()? {
                    match key.as_str() {
                        "end" => {
                            if tag.is_some() {
                                return Err(de::Error::duplicate_field("end"));
                            }
                            let val = map.next_value::<String>()?;
                            let parsed = match val.as_str() {
                                "ok" => KindTag::Ok,
                                "query_error" => KindTag::QueryError,
                                "file_error" => KindTag::FileError,
                                "sqlite_error" => KindTag::SqliteError,
                                _ => {
                                    return Err(de::Error::unknown_variant(
                                        &val,
                                        &["ok", "query_error", "file_error", "sqlite_error"],
                                    ));
                                }
                            };
                            if parsed == KindTag::Ok
                                && (message.is_some()
                                    || kind.is_some()
                                    || position.is_some()
                                    || raw_error.is_some())
                            {
                                return Err(de::Error::custom(
                                    "unexpected field for ok end marker",
                                ));
                            }
                            if parsed == KindTag::QueryError && raw_error.is_some() {
                                return Err(de::Error::unknown_field(
                                    "error",
                                    &["end", "message", "kind", "position"],
                                ));
                            }
                            if matches!(parsed, KindTag::FileError | KindTag::SqliteError)
                                && (message.is_some() || kind.is_some() || position.is_some())
                            {
                                return Err(de::Error::custom("unexpected query error field"));
                            }
                            tag = Some(parsed);
                        }
                        "message" => {
                            if matches!(
                                tag,
                                Some(KindTag::Ok | KindTag::FileError | KindTag::SqliteError)
                            ) {
                                return Err(de::Error::unknown_field("message", &["end"]));
                            }
                            if message.is_some() {
                                return Err(de::Error::duplicate_field("message"));
                            }
                            message = Some(map.next_value()?);
                        }
                        "kind" => {
                            if matches!(
                                tag,
                                Some(KindTag::Ok | KindTag::FileError | KindTag::SqliteError)
                            ) {
                                return Err(de::Error::unknown_field("kind", &["end"]));
                            }
                            if kind.is_some() {
                                return Err(de::Error::duplicate_field("kind"));
                            }
                            kind = Some(map.next_value()?);
                        }
                        "position" => {
                            if matches!(
                                tag,
                                Some(KindTag::Ok | KindTag::FileError | KindTag::SqliteError)
                            ) {
                                return Err(de::Error::unknown_field("position", &["end"]));
                            }
                            if position.is_some() {
                                return Err(de::Error::duplicate_field("position"));
                            }
                            position = Some(map.next_value()?);
                        }
                        "error" => {
                            if matches!(tag, Some(KindTag::Ok | KindTag::QueryError)) {
                                return Err(de::Error::unknown_field("error", &["end"]));
                            }
                            if raw_error.is_some() {
                                return Err(de::Error::duplicate_field("error"));
                            }
                            raw_error = Some(map.next_value()?);
                        }
                        other => {
                            return Err(de::Error::unknown_field(
                                other,
                                &["end", "message", "kind", "position", "error"],
                            ));
                        }
                    }
                }

                match tag.ok_or_else(|| de::Error::missing_field("end"))? {
                    KindTag::Ok => Ok(StreamEnd::Ok {}),
                    KindTag::QueryError => Ok(StreamEnd::QueryError {
                        message: message.ok_or_else(|| de::Error::missing_field("message"))?,
                        kind: kind.unwrap_or_default(),
                        position: position.flatten(),
                    }),
                    KindTag::FileError => {
                        let raw = raw_error.ok_or_else(|| de::Error::missing_field("error"))?;
                        let error: FileError =
                            serde_json::from_str(raw.get()).map_err(de::Error::custom)?;
                        Ok(StreamEnd::FileError { error })
                    }
                    KindTag::SqliteError => {
                        let raw = raw_error.ok_or_else(|| de::Error::missing_field("error"))?;
                        let error: SqliteError =
                            serde_json::from_str(raw.get()).map_err(de::Error::custom)?;
                        Ok(StreamEnd::SqliteError { error })
                    }
                }
            }
        }

        deserializer.deserialize_map(StreamEndVisitor)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SqliteError {
    pub kind: SqliteErrorKind,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<ErrorPosition>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reply {
    Preview(Preview),
    Imported(Vec<ImportedTable>),
    Rows(Rows),
    /// The file cannot be read as asked.
    File(FileError),
    /// DuckDB refused a query. The message holds no value of a row.
    Query(String),
    /// A column type has no exact representation.
    Unsupported(String),
    SqliteTest(SqliteTestInfo),
    SqliteDiscovered(SqliteDiscovery),
    SqliteRows(SqliteRows),
    SqliteError(SqliteError),
}
