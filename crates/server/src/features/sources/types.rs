use std::fmt;

use axum::http::StatusCode;
use data2dash_protocol::sources::{
    CatalogHierarchy, ConnectionUrlSpec, ConnectorCategory, ConnectorDescriptor,
    ConnectorErrorCode, ConnectorErrorDetail, ConnectorPreset, ErrorPosition, FieldGroup,
    FieldKind, FieldSpec, FieldValidation, FileInputSpec, ImportFileEntry, InvalidSealedSecret,
    ListImportFilesAnswer, OauthSpec, SealedSecret, SelectOption, SourceWarning, SqlDialect,
    TestSourceAnswer, WarningCode, WarningSeverity,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use time::OffsetDateTime;
use utoipa::ToSchema;
use uuid::Uuid;

use super::queries::{CatalogColumnRow, CatalogSchemaRow, CatalogTableRow, SourceRow};
use crate::error::ApiError;

fn empty_object() -> Value {
    Value::Object(serde_json::Map::new())
}

#[derive(Clone, Deserialize, ToSchema)]
pub struct SealedSecretInput {
    pub version: u8,
    /// 32-byte X25519 HPKE encapsulated key encoded as standard base64.
    pub enc: String,
    /// Base64-encoded AES-256-GCM ciphertext and authentication tag.
    pub ciphertext: String,
}

impl fmt::Debug for SealedSecretInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SealedSecretInput([REDACTED])")
    }
}

impl SealedSecretInput {
    pub fn into_protocol(self) -> Result<SealedSecret, ApiError> {
        SealedSecret::parse(self.version, &self.enc, &self.ciphertext).map_err(|err| match err {
            InvalidSealedSecret::UnsupportedVersion
            | InvalidSealedSecret::InvalidEncoding
            | InvalidSealedSecret::TooLarge => {
                ApiError::new(StatusCode::BAD_REQUEST, "source_config_invalid")
            }
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DiscoveryStatus {
    Pending,
    Running,
    Succeeded,
    Failed,
}

impl DiscoveryStatus {
    pub fn from_db(raw: &str) -> Self {
        match raw {
            "running" => Self::Running,
            "succeeded" => Self::Succeeded,
            "failed" => Self::Failed,
            _ => Self::Pending,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ConnectorCategoryDto {
    Database,
    File,
    Cloud,
    Api,
}

impl From<ConnectorCategory> for ConnectorCategoryDto {
    fn from(value: ConnectorCategory) -> Self {
        match value {
            ConnectorCategory::Database => Self::Database,
            ConnectorCategory::File => Self::File,
            ConnectorCategory::Cloud => Self::Cloud,
            ConnectorCategory::Api => Self::Api,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub enum SqlDialectDto {
    #[serde(rename = "postgresql")]
    PostgreSql,
    #[serde(rename = "mysql")]
    MySql,
    #[serde(rename = "sqlite")]
    Sqlite,
    #[serde(rename = "duckdb")]
    DuckDb,
}

impl From<SqlDialect> for SqlDialectDto {
    fn from(value: SqlDialect) -> Self {
        match value {
            SqlDialect::PostgreSql => Self::PostgreSql,
            SqlDialect::MySql => Self::MySql,
            SqlDialect::Sqlite => Self::Sqlite,
            SqlDialect::DuckDb => Self::DuckDb,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum CatalogHierarchyDto {
    DatabaseSchemaTable,
    DatabaseTable,
    TableOnly,
}

impl From<CatalogHierarchy> for CatalogHierarchyDto {
    fn from(value: CatalogHierarchy) -> Self {
        match value {
            CatalogHierarchy::DatabaseSchemaTable => Self::DatabaseSchemaTable,
            CatalogHierarchy::DatabaseTable => Self::DatabaseTable,
            CatalogHierarchy::TableOnly => Self::TableOnly,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum FieldKindDto {
    Text,
    Password,
    Number,
    Boolean,
    Select,
    Textarea,
    FilePath,
}

impl From<FieldKind> for FieldKindDto {
    fn from(value: FieldKind) -> Self {
        match value {
            FieldKind::Text => Self::Text,
            FieldKind::Password => Self::Password,
            FieldKind::Number => Self::Number,
            FieldKind::Boolean => Self::Boolean,
            FieldKind::Select => Self::Select,
            FieldKind::Textarea => Self::Textarea,
            FieldKind::FilePath => Self::FilePath,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum FieldGroupDto {
    Connection,
    Authentication,
    Tls,
    Advanced,
}

impl From<FieldGroup> for FieldGroupDto {
    fn from(value: FieldGroup) -> Self {
        match value {
            FieldGroup::Connection => Self::Connection,
            FieldGroup::Authentication => Self::Authentication,
            FieldGroup::Tls => Self::Tls,
            FieldGroup::Advanced => Self::Advanced,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct FieldValidationDto {
    pub min: Option<i64>,
    pub max: Option<i64>,
    pub max_length: Option<u32>,
    pub pattern: Option<String>,
}

impl From<FieldValidation> for FieldValidationDto {
    fn from(value: FieldValidation) -> Self {
        Self {
            min: value.min,
            max: value.max,
            max_length: value.max_length,
            pattern: value.pattern,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct SelectOptionDto {
    pub value: String,
    pub label_key: String,
}

impl From<SelectOption> for SelectOptionDto {
    fn from(value: SelectOption) -> Self {
        Self {
            value: value.value,
            label_key: value.label_key,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct FieldSpecDto {
    pub key: String,
    pub label_key: String,
    pub help_key: Option<String>,
    pub placeholder: Option<String>,
    pub kind: FieldKindDto,
    pub group: FieldGroupDto,
    pub required: bool,
    pub secret: bool,
    /// Whether the value decides where the secrets go. The browser seals these fields together
    /// with the secrets, and a change needs the secrets again.
    pub destination: bool,
    pub default_value: Option<Value>,
    pub validation: Option<FieldValidationDto>,
    pub options: Vec<SelectOptionDto>,
}

impl From<FieldSpec> for FieldSpecDto {
    fn from(value: FieldSpec) -> Self {
        Self {
            key: value.key,
            label_key: value.label_key,
            help_key: value.help_key,
            placeholder: value.placeholder,
            kind: value.kind.into(),
            group: value.group.into(),
            required: value.required,
            secret: value.secret,
            destination: value.destination,
            default_value: value.default_value,
            validation: value.validation.map(Into::into),
            options: value.options.into_iter().map(Into::into).collect(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct ConnectorPresetDto {
    pub id: String,
    pub label_key: String,
    pub defaults: Value,
}

impl From<ConnectorPreset> for ConnectorPresetDto {
    fn from(value: ConnectorPreset) -> Self {
        Self {
            id: value.id,
            label_key: value.label_key,
            defaults: value.defaults,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct ConnectionUrlSpecDto {
    pub schemes: Vec<String>,
    /// A field that takes such a URL. The browser fills the other fields from it and does not
    /// send it.
    #[schema(required)]
    pub field: Option<String>,
}

impl From<ConnectionUrlSpec> for ConnectionUrlSpecDto {
    fn from(value: ConnectionUrlSpec) -> Self {
        Self {
            schemes: value.schemes,
            field: value.field,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct FileInputSpecDto {
    /// Endings of the file names, without the dot.
    pub extensions: Vec<String>,
    /// The upload is previewed and converted into tables before a source can use it.
    pub tables: bool,
    /// A field that takes a path in the import folder of the runner, instead of an upload.
    #[schema(required)]
    pub import_field: Option<String>,
}

impl From<FileInputSpec> for FileInputSpecDto {
    fn from(value: FileInputSpec) -> Self {
        Self {
            extensions: value.extensions,
            tables: value.tables,
            import_field: value.import_field,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct OauthSpecDto {
    pub provider: String,
    pub picker: bool,
}

impl From<OauthSpec> for OauthSpecDto {
    fn from(value: OauthSpec) -> Self {
        Self {
            provider: value.provider,
            picker: value.picker,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct ConnectorDescriptorDto {
    pub kind: String,
    pub display_name_key: String,
    pub description_key: String,
    pub category: ConnectorCategoryDto,
    #[schema(required)]
    pub dialect: Option<SqlDialectDto>,
    pub hierarchy: CatalogHierarchyDto,
    pub supports_preview: bool,
    pub supports_query: bool,
    pub fields: Vec<FieldSpecDto>,
    pub presets: Vec<ConnectorPresetDto>,
    #[schema(required)]
    pub connection_url: Option<ConnectionUrlSpecDto>,
    #[schema(required)]
    pub file_input: Option<FileInputSpecDto>,
    #[schema(required)]
    pub oauth: Option<OauthSpecDto>,
    #[schema(required)]
    pub read_only_sql: Option<String>,
}

impl From<ConnectorDescriptor> for ConnectorDescriptorDto {
    fn from(value: ConnectorDescriptor) -> Self {
        Self {
            kind: value.kind,
            display_name_key: value.display_name_key,
            description_key: value.description_key,
            category: value.category.into(),
            dialect: value.dialect.map(Into::into),
            hierarchy: value.hierarchy.into(),
            supports_preview: value.supports_preview,
            supports_query: value.supports_query,
            fields: value.fields.into_iter().map(Into::into).collect(),
            presets: value.presets.into_iter().map(Into::into).collect(),
            connection_url: value.connection_url.map(Into::into),
            file_input: value.file_input.map(Into::into),
            oauth: value.oauth.map(Into::into),
            read_only_sql: value.read_only_sql,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum WarningCodeDto {
    WriteRights,
    Superuser,
    TableOwner,
    TlsDisabled,
    Custom(String),
}

impl From<WarningCode> for WarningCodeDto {
    fn from(value: WarningCode) -> Self {
        match value {
            WarningCode::WriteRights => Self::WriteRights,
            WarningCode::Superuser => Self::Superuser,
            WarningCode::TableOwner => Self::TableOwner,
            WarningCode::TlsDisabled => Self::TlsDisabled,
            WarningCode::Custom(other) => Self::Custom(other),
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum WarningSeverityDto {
    Info,
    Warning,
    Critical,
}

impl From<WarningSeverity> for WarningSeverityDto {
    fn from(value: WarningSeverity) -> Self {
        match value {
            WarningSeverity::Info => Self::Info,
            WarningSeverity::Warning => Self::Warning,
            WarningSeverity::Critical => Self::Critical,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct SourceWarningDto {
    pub code: WarningCodeDto,
    pub severity: WarningSeverityDto,
    pub message_key: String,
    pub details: Option<Value>,
}

impl From<SourceWarning> for SourceWarningDto {
    fn from(value: SourceWarning) -> Self {
        Self {
            code: value.code.into(),
            severity: value.severity.into(),
            message_key: value.message_key,
            details: value.details,
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ConnectorErrorCodeDto {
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

impl From<ConnectorErrorCode> for ConnectorErrorCodeDto {
    fn from(value: ConnectorErrorCode) -> Self {
        match value {
            ConnectorErrorCode::InvalidConfig => Self::InvalidConfig,
            ConnectorErrorCode::MissingSecret => Self::MissingSecret,
            ConnectorErrorCode::NetworkUnreachable => Self::NetworkUnreachable,
            ConnectorErrorCode::DnsFailed => Self::DnsFailed,
            ConnectorErrorCode::TlsError => Self::TlsError,
            ConnectorErrorCode::AuthenticationFailed => Self::AuthenticationFailed,
            ConnectorErrorCode::PermissionDenied => Self::PermissionDenied,
            ConnectorErrorCode::DatabaseNotFound => Self::DatabaseNotFound,
            ConnectorErrorCode::TableNotFound => Self::TableNotFound,
            ConnectorErrorCode::SyntaxError => Self::SyntaxError,
            ConnectorErrorCode::ReadOnlyViolation => Self::ReadOnlyViolation,
            ConnectorErrorCode::QueryTimeout => Self::QueryTimeout,
            ConnectorErrorCode::Cancelled => Self::Cancelled,
            ConnectorErrorCode::CorruptedFile => Self::CorruptedFile,
            ConnectorErrorCode::PathNotAllowed => Self::PathNotAllowed,
            ConnectorErrorCode::InvalidCatalog => Self::InvalidCatalog,
            ConnectorErrorCode::CatalogTooLarge => Self::CatalogTooLarge,
            ConnectorErrorCode::RowTooLarge => Self::RowTooLarge,
            ConnectorErrorCode::ResultTooLarge => Self::ResultTooLarge,
            ConnectorErrorCode::TooManyColumns => Self::TooManyColumns,
            ConnectorErrorCode::ValueError => Self::ValueError,
            ConnectorErrorCode::Unsupported => Self::Unsupported,
            ConnectorErrorCode::Internal => Self::Internal,
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, ToSchema)]
pub struct ErrorPositionDto {
    pub line: u32,
    pub column: u32,
}

impl From<ErrorPosition> for ErrorPositionDto {
    fn from(value: ErrorPosition) -> Self {
        Self {
            line: value.line,
            column: value.column,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct ConnectorErrorDetailDto {
    pub code: ConnectorErrorCodeDto,
    pub message: String,
    #[schema(required)]
    pub position: Option<ErrorPositionDto>,
    #[schema(required)]
    pub hint_key: Option<String>,
}

impl From<ConnectorErrorDetail> for ConnectorErrorDetailDto {
    fn from(value: ConnectorErrorDetail) -> Self {
        Self {
            code: value.code.into(),
            message: value.message,
            position: value.position.map(Into::into),
            hint_key: value.hint_key,
        }
    }
}

#[derive(Serialize, ToSchema)]
pub struct Source {
    pub id: Uuid,
    pub project_id: Uuid,
    pub runner_id: Uuid,
    pub name: String,
    pub kind: String,
    pub config: Value,
    pub warnings: Vec<SourceWarningDto>,
    pub discovery_status: DiscoveryStatus,
    #[schema(required)]
    pub discovery_error_code: Option<String>,
    #[serde(with = "time::serde::rfc3339::option")]
    #[schema(required)]
    pub last_discovered_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}

impl From<SourceRow> for Source {
    fn from(row: SourceRow) -> Self {
        let warnings: Vec<SourceWarning> = serde_json::from_value(row.warnings).unwrap_or_default();
        Self {
            id: row.id,
            project_id: row.project_id,
            runner_id: row.runner_id,
            name: row.name,
            kind: row.kind,
            config: row.config,
            warnings: warnings.into_iter().map(Into::into).collect(),
            discovery_status: DiscoveryStatus::from_db(&row.discovery_status),
            discovery_error_code: row.discovery_error_code,
            last_discovered_at: row.last_discovered_at,
            created_at: row.created_at,
            updated_at: row.updated_at,
        }
    }
}

#[derive(Deserialize, ToSchema)]
pub struct CreateSource {
    /// 1 to 80 characters after trimming.
    pub name: String,
    pub kind: String,
    #[serde(default = "empty_object")]
    pub config: Value,
    pub sealed_secret: Option<SealedSecretInput>,
}

#[derive(Deserialize, ToSchema)]
pub struct UpdateSource {
    /// 1 to 80 characters after trimming.
    pub name: Option<String>,
    pub config: Option<Value>,
    pub sealed_secret: Option<SealedSecretInput>,
}

#[derive(Deserialize, ToSchema)]
pub struct TestSourceInput {
    pub kind: String,
    #[serde(default = "empty_object")]
    pub config: Value,
    pub sealed_secret: Option<SealedSecretInput>,
}

#[derive(Default, Deserialize, ToSchema)]
pub struct TestSavedSourceInput {
    pub config: Option<Value>,
    pub sealed_secret: Option<SealedSecretInput>,
}

#[derive(Serialize, ToSchema)]
pub struct TestSourceResult {
    pub ok: bool,
    #[schema(required)]
    pub server_version: Option<String>,
    #[schema(required)]
    pub latency_ms: Option<u64>,
    pub warnings: Vec<SourceWarningDto>,
    #[schema(required)]
    pub error: Option<ConnectorErrorDetailDto>,
}

impl From<TestSourceAnswer> for TestSourceResult {
    fn from(answer: TestSourceAnswer) -> Self {
        Self {
            ok: answer.ok,
            server_version: answer.server_version,
            latency_ms: answer.latency_ms,
            warnings: answer.warnings.into_iter().map(Into::into).collect(),
            error: answer.error.map(Into::into),
        }
    }
}

#[derive(Serialize, ToSchema)]
pub struct DiscoveryAccepted {
    pub source_id: Uuid,
    pub status: DiscoveryStatus,
}

#[derive(Serialize, ToSchema)]
pub struct CatalogSchema {
    pub id: Uuid,
    pub source_id: Uuid,
    pub database_name: String,
    pub schema_name: String,
}

impl From<CatalogSchemaRow> for CatalogSchema {
    fn from(row: CatalogSchemaRow) -> Self {
        Self {
            id: row.id,
            source_id: row.source_id,
            database_name: row.database_name,
            schema_name: row.schema_name,
        }
    }
}

#[derive(Serialize, ToSchema)]
pub struct CatalogTable {
    pub id: Uuid,
    pub source_id: Uuid,
    pub schema_id: Uuid,
    pub database_name: String,
    pub schema_name: String,
    pub name: String,
    pub kind: String,
    #[schema(required)]
    pub row_estimate: Option<i64>,
    #[schema(required)]
    pub source_comment: Option<String>,
    #[schema(required)]
    pub user_description: Option<String>,
    pub column_count: i64,
}

impl From<CatalogTableRow> for CatalogTable {
    fn from(row: CatalogTableRow) -> Self {
        Self {
            id: row.id,
            source_id: row.source_id,
            schema_id: row.schema_id,
            database_name: row.database_name,
            schema_name: row.schema_name,
            name: row.name,
            kind: row.kind,
            row_estimate: row.row_estimate,
            source_comment: row.source_comment,
            user_description: row.user_description,
            column_count: row.column_count,
        }
    }
}

#[derive(Serialize, ToSchema)]
pub struct CatalogColumn {
    pub id: Uuid,
    pub table_id: Uuid,
    pub name: String,
    pub ordinal_position: i32,
    pub data_type: String,
    pub canonical_type: String,
    pub nullable: bool,
    pub is_primary_key: bool,
    #[schema(required)]
    pub primary_key_position: Option<i16>,
    pub is_indexed: bool,
    #[schema(required)]
    pub source_comment: Option<String>,
    #[schema(required)]
    pub user_description: Option<String>,
}

impl From<CatalogColumnRow> for CatalogColumn {
    fn from(row: CatalogColumnRow) -> Self {
        Self {
            id: row.id,
            table_id: row.table_id,
            name: row.name,
            ordinal_position: row.ordinal_position,
            data_type: row.data_type,
            canonical_type: row.canonical_type,
            nullable: row.nullable,
            is_primary_key: row.is_primary_key,
            primary_key_position: row.primary_key_position,
            is_indexed: row.is_indexed,
            source_comment: row.source_comment,
            user_description: row.user_description,
        }
    }
}

#[derive(Deserialize, ToSchema)]
pub struct UpdateDescription {
    /// Up to 2,000 characters after trimming. Send `null` or empty string to clear.
    pub description: Option<String>,
}

#[derive(Default, Deserialize)]
pub struct ListTablesQuery {
    pub schema_id: Option<Uuid>,
    pub search: Option<String>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

#[derive(Serialize)]
#[serde(tag = "type", rename = "source_discovery")]
pub struct SourceDiscoveryEvent {
    pub project_id: Uuid,
    pub source_id: Uuid,
    pub status: DiscoveryStatus,
    pub tables_discovered: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub struct ImportFileEntryDto {
    pub path: String,
    pub size: u64,
}

impl From<ImportFileEntry> for ImportFileEntryDto {
    fn from(entry: ImportFileEntry) -> Self {
        Self {
            path: entry.path,
            size: entry.size,
        }
    }
}

#[derive(Serialize, ToSchema)]
pub struct ImportFilesAnswer {
    pub folder_missing: bool,
    #[schema(required)]
    pub message: Option<String>,
    #[schema(required)]
    pub message_key: Option<String>,
    pub files: Vec<ImportFileEntryDto>,
    pub truncated: bool,
}

impl From<ListImportFilesAnswer> for ImportFilesAnswer {
    fn from(answer: ListImportFilesAnswer) -> Self {
        let message = if answer.folder_missing {
            Some(
                "The /data/import folder is not mounted or does not exist on this runner."
                    .to_owned(),
            )
        } else {
            None
        };
        Self {
            folder_missing: answer.folder_missing,
            message,
            message_key: answer.message_key,
            files: answer.files.into_iter().map(Into::into).collect(),
            truncated: answer.truncated,
        }
    }
}
