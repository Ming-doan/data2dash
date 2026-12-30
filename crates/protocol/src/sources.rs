//! Connector descriptors, HPKE secret envelopes, catalog discovery types, and source requests
//! shared by the server and the runner.

use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::{
    identity::{Base64, PublicKeys, statement::Statement},
    request::{Never, Request},
};

/// HPKE `info` parameter for source secret envelopes (RFC 9180 Base mode).
pub const HPKE_INFO: &[u8] = b"data2dash secret envelope v1";

/// Current envelope format version.
pub const SEALED_SECRET_VERSION: u8 = 1;

/// Maximum decoded ciphertext size in bytes for a sealed secret (64 KiB).
pub const MAX_SEALED_SECRET_BYTES: usize = 65_536;

/// Maximum serialized `config` JSON size in bytes (64 KiB).
pub const MAX_SOURCE_CONFIG_BYTES: usize = 65_536;

/// Builds the HPKE additional authenticated data (AAD) binding a sealed secret to the runner's
/// public keys, project ID, and connector kind using 4-byte big-endian length-prefixed parts.
#[must_use]
pub fn secret_aad(keys: &PublicKeys, project_id: Uuid, kind: &str) -> Vec<u8> {
    Statement::new("data2dash source secret v1")
        .with(&keys.signing_key.0)
        .with(&keys.sealing_key.0)
        .with(project_id.as_bytes())
        .with(kind.as_bytes())
        .into_bytes()
}

/// An HPKE-encrypted secret envelope sealed in the browser for a runner's X25519 sealing key.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SealedSecret {
    pub version: u8,
    pub enc: Base64<32>,
    pub ciphertext: String,
}

/// Reason a [`SealedSecret`] failed structural validation before reaching a runner.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum InvalidSealedSecret {
    #[error("unsupported sealed secret version")]
    UnsupportedVersion,
    #[error("invalid sealed secret encoding")]
    InvalidEncoding,
    #[error("sealed secret exceeds maximum allowed size")]
    TooLarge,
}

impl SealedSecret {
    /// Validates envelope version, key encoding, base64 ciphertext syntax, and 64 KiB cap.
    pub fn parse(version: u8, enc: &str, ciphertext: &str) -> Result<Self, InvalidSealedSecret> {
        use base64::{Engine as _, prelude::BASE64_STANDARD};

        if version != SEALED_SECRET_VERSION {
            return Err(InvalidSealedSecret::UnsupportedVersion);
        }
        let enc = Base64::<32>::decode(enc).ok_or(InvalidSealedSecret::InvalidEncoding)?;
        if ciphertext.is_empty() {
            return Err(InvalidSealedSecret::InvalidEncoding);
        }
        if ciphertext.len() > (MAX_SEALED_SECRET_BYTES / 3 + 1) * 4 {
            return Err(InvalidSealedSecret::TooLarge);
        }
        let decoded = BASE64_STANDARD
            .decode(ciphertext)
            .map_err(|_| InvalidSealedSecret::InvalidEncoding)?;
        if decoded.is_empty() || decoded.len() > MAX_SEALED_SECRET_BYTES {
            return Err(InvalidSealedSecret::TooLarge);
        }
        Ok(Self {
            version,
            enc,
            ciphertext: ciphertext.to_owned(),
        })
    }
}

impl fmt::Debug for SealedSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SealedSecret([REDACTED])")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectorCategory {
    Database,
    File,
    Cloud,
    Api,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SqlDialect {
    #[serde(rename = "postgresql")]
    PostgreSql,
    #[serde(rename = "mysql")]
    MySql,
    #[serde(rename = "sqlite")]
    Sqlite,
    #[serde(rename = "duckdb")]
    DuckDb,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CatalogHierarchy {
    DatabaseSchemaTable,
    DatabaseTable,
    TableOnly,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FieldKind {
    Text,
    Password,
    Number,
    Boolean,
    Select,
    Textarea,
    FilePath,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FieldGroup {
    Connection,
    Authentication,
    Tls,
    Advanced,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldValidation {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_length: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pattern: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SelectOption {
    pub value: String,
    pub label_key: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldSpec {
    pub key: String,
    pub label_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub help_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<String>,
    pub kind: FieldKind,
    pub group: FieldGroup,
    pub required: bool,
    pub secret: bool,
    /// Whether the value decides where the secrets go, such as host, port and TLS settings. The
    /// runner uses a secret only with the values that were sealed together with it.
    pub destination: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_value: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub validation: Option<FieldValidation>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<SelectOption>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectorPreset {
    pub id: String,
    pub label_key: String,
    pub defaults: Value,
}

/// The source can be filled in from a URL such as `postgres://user@host:5432/database`. The
/// browser reads it into the fields `host`, `port`, `database`, `username`, `tls_mode` and the
/// secret `password`, so that a password in it never leaves the browser in clear text.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectionUrlSpec {
    pub schemes: Vec<String>,
    /// A declared field that takes such a URL. The browser does not send it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
}

/// What the browser has to know about the field of kind `file_path`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileInputSpec {
    /// Endings of the file names, without the dot.
    pub extensions: Vec<String>,
    /// The upload is previewed and converted into tables before a source can use it.
    pub tables: bool,
    /// A field that takes a path in the import folder of the runner, instead of an upload.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub import_field: Option<String>,
}

/// OAuth authorization and optional file picker flow for cloud/API connectors.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OauthSpec {
    /// Provider identifier used in `/api/v1/projects/{project_id}/sources/oauth/{provider}`.
    pub provider: String,
    /// Whether the form opens a provider file picker after OAuth sign-in.
    #[serde(default)]
    pub picker: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectorDescriptor {
    pub kind: String,
    pub display_name_key: String,
    pub description_key: String,
    pub category: ConnectorCategory,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dialect: Option<SqlDialect>,
    pub hierarchy: CatalogHierarchy,
    pub supports_preview: bool,
    pub supports_query: bool,
    pub fields: Vec<FieldSpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub presets: Vec<ConnectorPreset>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection_url: Option<ConnectionUrlSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_input: Option<FileInputSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth: Option<OauthSpec>,
    /// SQL that creates a login which can only read, ready to copy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_only_sql: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WarningCode {
    WriteRights,
    Superuser,
    TableOwner,
    TlsDisabled,
    Custom(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WarningSeverity {
    Info,
    Warning,
    Critical,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceWarning {
    pub code: WarningCode,
    pub severity: WarningSeverity,
    pub message_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<Value>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectorErrorCode {
    InvalidConfig,
    MissingSecret,
    NetworkUnreachable,
    DnsFailed,
    TlsError,
    AuthenticationFailed,
    PermissionDenied,
    DatabaseNotFound,
    TableNotFound,
    SyntaxError,
    ReadOnlyViolation,
    QueryTimeout,
    Cancelled,
    CorruptedFile,
    PathNotAllowed,
    InvalidCatalog,
    CatalogTooLarge,
    RowTooLarge,
    ResultTooLarge,
    TooManyColumns,
    ValueError,
    Unsupported,
    Internal,
}

impl ConnectorErrorCode {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InvalidConfig => "invalid_config",
            Self::MissingSecret => "missing_secret",
            Self::NetworkUnreachable => "network_unreachable",
            Self::DnsFailed => "dns_failed",
            Self::TlsError => "tls_error",
            Self::AuthenticationFailed => "authentication_failed",
            Self::PermissionDenied => "permission_denied",
            Self::DatabaseNotFound => "database_not_found",
            Self::TableNotFound => "table_not_found",
            Self::SyntaxError => "syntax_error",
            Self::ReadOnlyViolation => "read_only_violation",
            Self::QueryTimeout => "query_timeout",
            Self::Cancelled => "cancelled",
            Self::CorruptedFile => "corrupted_file",
            Self::PathNotAllowed => "path_not_allowed",
            Self::InvalidCatalog => "invalid_catalog",
            Self::CatalogTooLarge => "catalog_too_large",
            Self::RowTooLarge => "row_too_large",
            Self::ResultTooLarge => "result_too_large",
            Self::TooManyColumns => "too_many_columns",
            Self::ValueError => "value_error",
            Self::Unsupported => "unsupported",
            Self::Internal => "internal",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorPosition {
    pub line: u32,
    pub column: u32,
}

impl ErrorPosition {
    /// Converts a 0-based UTF-8 byte offset in `sql` into 1-based `(line, column)` counting
    /// Unicode scalar values.
    #[must_use]
    pub fn from_byte_offset(sql: &str, byte_offset: usize) -> Self {
        let mut line: u32 = 1;
        let mut col: u32 = 1;
        for (idx, ch) in sql.char_indices() {
            if idx >= byte_offset {
                return Self { line, column: col };
            }
            if ch == '\n' {
                line += 1;
                col = 1;
            } else {
                col += 1;
            }
        }
        Self { line, column: col }
    }

    /// Converts a 1-based character offset in `sql` into 1-based `(line, column)`.
    #[must_use]
    pub fn from_char_offset_1based(sql: &str, char_offset_1based: u32) -> Option<Self> {
        if char_offset_1based == 0 {
            return None;
        }
        let target = (char_offset_1based - 1) as usize;
        let mut line: u32 = 1;
        let mut col: u32 = 1;
        for (idx, ch) in sql.chars().enumerate() {
            if idx == target {
                return Some(Self { line, column: col });
            }
            if ch == '\n' {
                line += 1;
                col = 1;
            } else {
                col += 1;
            }
        }
        Some(Self { line, column: col })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectorErrorDetail {
    pub code: ConnectorErrorCode,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<ErrorPosition>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint_key: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TableKind {
    Table,
    View,
    MaterializedView,
    Sheet,
    File,
}

impl TableKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Table => "table",
            Self::View => "view",
            Self::MaterializedView => "materialized_view",
            Self::Sheet => "sheet",
            Self::File => "file",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CanonicalType {
    Boolean,
    Int64,
    Uint64,
    Float64,
    Decimal,
    Text,
    Date,
    Time,
    Timestamp,
    TimestampTz,
    Uuid,
    Json,
    Binary,
    Array,
    Unknown,
}

impl CanonicalType {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Boolean => "boolean",
            Self::Int64 => "int64",
            Self::Uint64 => "uint64",
            Self::Float64 => "float64",
            Self::Decimal => "decimal",
            Self::Text => "text",
            Self::Date => "date",
            Self::Time => "time",
            Self::Timestamp => "timestamp",
            Self::TimestampTz => "timestamp_tz",
            Self::Uuid => "uuid",
            Self::Json => "json",
            Self::Binary => "binary",
            Self::Array => "array",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredColumn {
    pub name: String,
    pub ordinal_position: i32,
    pub data_type: String,
    pub canonical_type: CanonicalType,
    pub nullable: bool,
    pub is_primary_key: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub primary_key_position: Option<i16>,
    /// An index gives the rows in the order of this column, so a preview can sort by it. A column
    /// that is only somewhere in an index is not marked.
    pub is_indexed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredForeignKey {
    pub constraint_name: String,
    pub from_columns: Vec<String>,
    pub to_database: String,
    pub to_schema: String,
    pub to_table: String,
    pub to_columns: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredTable {
    pub database_name: String,
    pub schema_name: String,
    pub name: String,
    pub kind: TableKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub row_estimate: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub columns: Vec<DiscoveredColumn>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub foreign_keys: Vec<DiscoveredForeignKey>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListConnectors {}

impl Request for ListConnectors {
    const KIND: &'static str = "sources.list_connectors";
    type Event = Never;
    type Answer = Vec<ConnectorDescriptor>;

    fn idempotency_key(&self) -> Option<Uuid> {
        None
    }
}

/// Asks whether a source may have these settings, before the server stores them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckSourceConfig {
    pub project_id: Uuid,
    /// A source that keeps its stored secret. The answer is an error when the secret may not be
    /// used with these settings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_id: Option<Uuid>,
    pub kind: String,
    pub config: Value,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckSourceConfigAnswer {}

impl Request for CheckSourceConfig {
    const KIND: &'static str = "sources.check_config";
    type Event = Never;
    type Answer = CheckSourceConfigAnswer;

    fn idempotency_key(&self) -> Option<Uuid> {
        None
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestSource {
    pub project_id: Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_id: Option<Uuid>,
    pub kind: String,
    pub config: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sealed_secret: Option<SealedSecret>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestSourceAnswer {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latency_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<SourceWarning>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ConnectorErrorDetail>,
}

impl Request for TestSource {
    const KIND: &'static str = "sources.test";
    type Event = Never;
    type Answer = TestSourceAnswer;

    fn idempotency_key(&self) -> Option<Uuid> {
        None
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PutSourceSecret {
    pub idempotency_key: Uuid,
    pub project_id: Uuid,
    pub source_id: Uuid,
    pub kind: String,
    /// The settings that the secret is for.
    pub config: Value,
    pub sealed_secret: SealedSecret,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PutSourceSecretAnswer {}

impl Request for PutSourceSecret {
    const KIND: &'static str = "sources.put_secret";
    type Event = Never;
    type Answer = PutSourceSecretAnswer;

    fn idempotency_key(&self) -> Option<Uuid> {
        Some(self.idempotency_key)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeleteSourceSecret {
    pub idempotency_key: Uuid,
    pub source_id: Uuid,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeleteSourceSecretAnswer {
    pub deleted: bool,
}

impl Request for DeleteSourceSecret {
    const KIND: &'static str = "sources.delete_secret";
    type Event = Never;
    type Answer = DeleteSourceSecretAnswer;

    fn idempotency_key(&self) -> Option<Uuid> {
        Some(self.idempotency_key)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoverSource {
    pub project_id: Uuid,
    pub source_id: Uuid,
    pub kind: String,
    pub config: Value,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoverProgress {
    pub tables_discovered: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoverSummary {
    pub schema_count: u64,
    pub table_count: u64,
    pub column_count: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<SourceWarning>,
}

impl Request for DiscoverSource {
    const KIND: &'static str = "sources.discover";
    type Event = DiscoverProgress;
    type Answer = DiscoverSummary;

    fn idempotency_key(&self) -> Option<Uuid> {
        None
    }
}

/// Lists SQLite database files inside the runner's `/data/import` directory.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListImportFiles {}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportFileEntry {
    pub path: String,
    pub size: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListImportFilesAnswer {
    pub folder_missing: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_key: Option<String>,
    pub files: Vec<ImportFileEntry>,
    #[serde(default)]
    pub truncated: bool,
}

impl Request for ListImportFiles {
    const KIND: &'static str = "sources.list_import_files";
    type Event = Never;
    type Answer = ListImportFilesAnswer;

    fn idempotency_key(&self) -> Option<Uuid> {
        None
    }
}
