//! Shared connector abstraction, registry, typed cell/query values, and conformance tests.

#[cfg(any(test, feature = "test-support"))]
pub mod conformance;
pub mod file;
pub mod google_sheets;
#[cfg(any(test, feature = "test-support"))]
pub mod memory;
pub mod mysql;
pub mod postgres;
pub mod registry;
pub mod result;
pub mod source_secrets;
pub mod sqlite;

use std::{borrow::Cow, collections::BTreeMap, fmt, sync::Arc, time::Duration};

use base64::{Engine as _, prelude::BASE64_STANDARD};
use data2dash_protocol::{
    Failure,
    catalog::CatalogError,
    preview::SORT_NOT_ALLOWED,
    sources::{
        CanonicalType, ConnectorDescriptor, ConnectorErrorCode, ConnectorErrorDetail,
        DiscoverSummary, DiscoveredTable, ErrorPosition, SourceWarning, TestSourceAnswer,
    },
};
use data2dash_sqlguard::{CheckedQuery, Dialect};
use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use zeroize::Zeroizing;

pub use self::registry::ConnectorRegistry;
pub use self::result::{
    CollectSink, CutReason, Flow, JsonRowWriter, OverLimit, QueryColumn, ResultLimits, ResultSink,
    RowBudget, RowBudgetExceeded, map_guard_error, validate_json_row_line, write_row,
};
use crate::{
    client::Status, connectors::google_sheets::api::PeerOAuthRefresher, files::Files,
    projects::ProjectDir,
};
use source_secrets::SourceSecrets;
use tokio::sync::watch;

pub const MAX_PREVIEW_PAGE_SIZE: u32 = 100;
pub const MAX_PREVIEW_OFFSET: u64 = 10_000;
pub const DEFAULT_QUERY_TIMEOUT: Duration = Duration::from_secs(30);
pub const MAX_QUERY_TIMEOUT: Duration = Duration::from_secs(300);
pub const DEFAULT_QUERY_MAX_ROWS: u64 = 10_000;
pub const DEFAULT_QUERY_MAX_BYTES: u64 = 10 * 1024 * 1024;

/// The connectors that the runner offers.
#[must_use]
pub fn built_in(files: &Arc<Files>) -> ConnectorRegistry {
    let mut connectors = ConnectorRegistry::new();
    connectors.register(Arc::new(mysql::MysqlConnector::new()));
    connectors.register(Arc::new(postgres::PostgresConnector::new()));
    connectors.register(Arc::new(sqlite::SqliteConnector::new(Arc::clone(files))));
    connectors.register(Arc::new(
        google_sheets::GoogleSheetsConnector::without_refresh(Arc::clone(files)),
    ));
    for connector in file::connectors(files) {
        connectors.register(connector);
    }
    connectors
}

/// The connectors that the runner offers with live OAuth token refresh over the server peer.
#[must_use]
pub fn built_in_with_oauth(
    files: &Arc<Files>,
    source_secrets: Arc<SourceSecrets>,
    status: watch::Receiver<Status>,
) -> ConnectorRegistry {
    let mut connectors = ConnectorRegistry::new();
    connectors.register(Arc::new(mysql::MysqlConnector::new()));
    connectors.register(Arc::new(postgres::PostgresConnector::new()));
    connectors.register(Arc::new(sqlite::SqliteConnector::new(Arc::clone(files))));
    connectors.register(Arc::new(google_sheets::GoogleSheetsConnector::new(
        Arc::clone(files),
        Some(source_secrets),
        Arc::new(PeerOAuthRefresher::new(status)),
    )));
    for connector in file::connectors(files) {
        connectors.register(connector);
    }
    connectors
}

/// Decrypted source secrets held in zeroized memory and always redacted from debug/display output.
#[derive(Clone, Default, Deserialize)]
#[serde(transparent)]
pub struct SecretMap {
    entries: BTreeMap<String, Zeroizing<String>>,
}

impl SecretMap {
    #[must_use]
    pub fn empty() -> Self {
        Self::default()
    }

    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn from_pairs<'a>(pairs: impl IntoIterator<Item = (&'a str, &'a str)>) -> Self {
        let entries = pairs
            .into_iter()
            .map(|(k, v)| (k.to_owned(), Zeroizing::new(v.to_owned())))
            .collect();
        Self { entries }
    }

    #[must_use]
    pub fn get(&self, key: &str) -> Option<&str> {
        self.entries.get(key).map(|value| value.as_str())
    }
}

impl fmt::Debug for SecretMap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretMap([REDACTED])")
    }
}

impl fmt::Display for SecretMap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

pub struct ConnectorContext<'a> {
    pub project_id: Uuid,
    pub source_id: Option<Uuid>,
    pub config: &'a Value,
    pub secrets: &'a SecretMap,
    pub project_dir: Option<&'a ProjectDir>,
    pub cancel: CancellationToken,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TableRef {
    pub database_name: String,
    pub schema_name: String,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PageCursor {
    Offset(u64),
    Keyset(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SortDirection {
    Asc,
    Desc,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SortSpec {
    pub column: String,
    pub direction: SortDirection,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreviewRequest {
    pub table: TableRef,
    pub page_size: u32,
    pub cursor: Option<PageCursor>,
    pub sort: Vec<SortSpec>,
}

impl PreviewRequest {
    #[must_use]
    pub fn clamped_page_size(&self) -> u32 {
        self.page_size.clamp(1, MAX_PREVIEW_PAGE_SIZE)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResultColumn {
    pub name: String,
    pub data_type: String,
    pub canonical_type: CanonicalType,
}

#[derive(Clone, Debug, PartialEq)]
pub enum CellValue {
    Null,
    Boolean(bool),
    Int64(i64),
    Uint64(u64),
    Float64(f64),
    Decimal(String),
    Text(String),
    Date(String),
    Time(String),
    Timestamp(String),
    TimestampTz(String),
    Uuid(Uuid),
    Json(Value),
    /// Raw JSON text preserved verbatim so numbers beyond `f64` precision or exponent range
    /// (`1e400`) are not rounded by Rust `serde_json::Value` or browser `JSON.parse`.
    JsonRaw(String),
    Bytes(Vec<u8>),
    Array(Vec<CellValue>),
}

impl CellValue {
    /// Serializes a cell to compact JSON while preserving 64-bit integers and decimals as strings
    /// so JavaScript clients never lose precision.
    #[must_use]
    pub fn to_wire_json(&self) -> Value {
        match self {
            Self::Null => Value::Null,
            Self::Boolean(value) => Value::Bool(*value),
            Self::Int64(value) => Value::String(value.to_string()),
            Self::Uint64(value) => Value::String(value.to_string()),
            Self::Float64(value) => {
                if value.is_nan() {
                    Value::String("NaN".to_owned())
                } else if *value == f64::INFINITY {
                    Value::String("Infinity".to_owned())
                } else if *value == f64::NEG_INFINITY {
                    Value::String("-Infinity".to_owned())
                } else {
                    let normalized = if *value == 0.0 { 0.0 } else { *value };
                    serde_json::Number::from_f64(normalized).map_or(Value::Null, Value::Number)
                }
            }
            Self::Decimal(value)
            | Self::Text(value)
            | Self::Date(value)
            | Self::Time(value)
            | Self::Timestamp(value)
            | Self::TimestampTz(value) => Value::String(value.clone()),
            Self::Uuid(value) => Value::String(value.to_string()),
            Self::Json(value) => value.clone(),
            Self::JsonRaw(raw) => Value::String(raw.clone()),
            Self::Bytes(bytes) => Value::String(BASE64_STANDARD.encode(bytes)),
            Self::Array(items) => Value::Array(items.iter().map(Self::to_wire_json).collect()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreviewPage {
    pub columns: Vec<ResultColumn>,
    /// Compact JSON array lines ending with `\n` (`[cell0,cell1,...]\n`), matching the wire
    /// format produced by [`Connector::query`] and bounded by one [`RowBudget`].
    pub rows: Vec<Vec<u8>>,
    pub next_cursor: Option<PageCursor>,
    pub total_rows_estimate: Option<u64>,
}

impl PreviewPage {
    /// Parses a single stored JSON row line into JSON values (for test assertions).
    #[must_use]
    pub fn row_json_values(&self, index: usize) -> Vec<Value> {
        let trimmed = self.rows[index]
            .strip_suffix(b"\n")
            .unwrap_or(&self.rows[index]);
        serde_json::from_slice(trimmed).expect("stored preview row line must be valid JSON array")
    }

    /// Parses all stored JSON row lines into JSON values (for test assertions).
    #[must_use]
    pub fn all_json_rows(&self) -> Vec<Vec<Value>> {
        (0..self.rows.len())
            .map(|i| self.row_json_values(i))
            .collect()
    }
}

#[derive(Clone, PartialEq)]
pub enum QueryParam {
    Null,
    Boolean(bool),
    Int64(i64),
    Float64(f64),
    Decimal(String),
    Text(String),
    Date(time::Date),
    Timestamp(String),
    Bytes(Vec<u8>),
}

impl fmt::Debug for QueryParam {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let kind = match self {
            Self::Null => return f.write_str("QueryParam::Null"),
            Self::Boolean(_) => "Boolean",
            Self::Int64(_) => "Int64",
            Self::Float64(_) => "Float64",
            Self::Decimal(_) => "Decimal",
            Self::Text(_) => "Text",
            Self::Date(_) => "Date",
            Self::Timestamp(_) => "Timestamp",
            Self::Bytes(_) => "Bytes",
        };
        write!(f, "QueryParam::{kind}([REDACTED])")
    }
}

#[derive(Clone, PartialEq)]
enum QuerySql {
    Checked(CheckedQuery),
    #[cfg(any(test, feature = "test-support"))]
    Raw(String),
}

/// A validated query request sent to [`Connector::query`].
#[derive(Clone, PartialEq)]
pub struct QueryRequest {
    query: QuerySql,
    pub params: Vec<QueryParam>,
    pub timeout: Duration,
}

impl fmt::Debug for QueryRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("QueryRequest")
            .field("query", &"[REDACTED]")
            .field("param_count", &self.params.len())
            .field("timeout", &self.timeout)
            .finish()
    }
}

/// Database-facing SQL text resolved from a [`QueryRequest`], plus position mapping back to
/// user SQL.
pub struct ResolvedQuery<'a> {
    sql: Cow<'a, str>,
    checked: Option<&'a CheckedQuery>,
}

impl ResolvedQuery<'_> {
    #[must_use]
    pub fn sql(&self) -> &str {
        &self.sql
    }

    #[must_use]
    pub fn map_error(&self, mut err: ConnectorError) -> ConnectorError {
        if let (Some(cq), Some(pos)) = (self.checked, err.position) {
            let (line, column) = cq.user_position(u64::from(pos.line), u64::from(pos.column));
            err.position = Some(ErrorPosition {
                line: u32::try_from(line).unwrap_or(u32::MAX),
                column: u32::try_from(column).unwrap_or(u32::MAX),
            });
        }
        err
    }
}

impl QueryRequest {
    #[must_use]
    pub fn checked(query: CheckedQuery, params: Vec<QueryParam>, timeout: Duration) -> Self {
        Self {
            query: QuerySql::Checked(query),
            params,
            timeout,
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn raw(sql: impl Into<String>, params: Vec<QueryParam>, timeout: Duration) -> Self {
        Self {
            query: QuerySql::Raw(sql.into()),
            params,
            timeout,
        }
    }

    #[must_use]
    pub fn clamped_timeout(&self) -> Duration {
        self.timeout.min(MAX_QUERY_TIMEOUT)
    }

    pub fn resolve_for_dialect(
        &self,
        dialect: Dialect,
    ) -> Result<ResolvedQuery<'_>, ConnectorError> {
        match &self.query {
            QuerySql::Checked(cq) => {
                if cq.checked().dialect() != dialect {
                    return Err(ConnectorError::invalid_config(
                        "checked query dialect does not match connector dialect",
                    ));
                }
                Ok(ResolvedQuery {
                    sql: Cow::Borrowed(cq.checked().sql()),
                    checked: Some(cq),
                })
            }
            #[cfg(any(test, feature = "test-support"))]
            QuerySql::Raw(raw) => {
                let checked = data2dash_sqlguard::check(raw, dialect).map_err(map_guard_error)?;
                Ok(ResolvedQuery {
                    sql: Cow::Owned(checked.sql().to_owned()),
                    checked: None,
                })
            }
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn raw_sql_for_test(&self) -> &str {
        match &self.query {
            QuerySql::Checked(cq) => cq.checked().sql(),
            QuerySql::Raw(raw) => raw.as_str(),
        }
    }
}

/// Safe connector error that never echoes secrets, tokens, or row values.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{code:?}: {message}")]
pub struct ConnectorError {
    pub code: ConnectorErrorCode,
    pub message: String,
    pub position: Option<ErrorPosition>,
    pub hint_key: Option<String>,
}

impl ConnectorError {
    #[must_use]
    pub fn new(code: ConnectorErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            position: None,
            hint_key: None,
        }
    }

    #[must_use]
    pub fn invalid_config(message: impl Into<String>) -> Self {
        Self::new(ConnectorErrorCode::InvalidConfig, message)
    }

    #[must_use]
    pub fn missing_secret(message: impl Into<String>) -> Self {
        Self::new(ConnectorErrorCode::MissingSecret, message)
    }

    #[must_use]
    pub fn authentication_failed(message: impl Into<String>) -> Self {
        Self::new(ConnectorErrorCode::AuthenticationFailed, message)
    }

    #[must_use]
    pub fn read_only_violation(message: impl Into<String>) -> Self {
        Self::new(ConnectorErrorCode::ReadOnlyViolation, message)
    }

    #[must_use]
    pub fn cancelled() -> Self {
        Self::new(ConnectorErrorCode::Cancelled, "operation cancelled")
    }

    #[must_use]
    pub fn cancel_unconfirmed(message: impl Into<String>) -> Self {
        Self::new(ConnectorErrorCode::Internal, message).with_hint("queries.cancel_unconfirmed")
    }

    #[must_use]
    pub fn is_cancel_unconfirmed(&self) -> bool {
        self.hint_key.as_deref() == Some("queries.cancel_unconfirmed")
    }

    #[must_use]
    pub fn with_position(mut self, position: ErrorPosition) -> Self {
        self.position = Some(position);
        self
    }

    #[must_use]
    pub fn with_hint(mut self, hint_key: impl Into<String>) -> Self {
        self.hint_key = Some(hint_key.into());
        self
    }

    #[must_use]
    pub fn into_detail(self) -> ConnectorErrorDetail {
        ConnectorErrorDetail {
            code: self.code,
            message: self.message,
            position: self.position,
            hint_key: self.hint_key,
        }
    }

    #[must_use]
    pub fn to_failure(self) -> Failure {
        let code = self.code.as_str().to_owned();
        let message = self.message.clone();
        let detail = self.into_detail();
        let mut failure = Failure::new(code, message);
        if let Ok(details) = serde_json::to_value(detail) {
            failure = failure.with_details(details);
        }
        failure
    }
}

impl From<CatalogError> for ConnectorError {
    fn from(error: CatalogError) -> Self {
        Self::new(error.code(), error.to_string())
    }
}

/// Refuses keys that the connector does not declare, and secrets. So no setting can change where a
/// secret goes without being seen, and no password reaches the database of the server.
pub fn check_fields(
    descriptor: &ConnectorDescriptor,
    config: &Value,
) -> Result<(), ConnectorError> {
    let Some(config) = config.as_object() else {
        return Err(ConnectorError::invalid_config(
            "source config must be a JSON object",
        ));
    };
    for key in config.keys() {
        let field = descriptor.fields.iter().find(|field| field.key == *key);
        match field {
            None => {
                return Err(ConnectorError::invalid_config(
                    "source config has an unknown field",
                ));
            }
            Some(field) if field.secret => {
                return Err(ConnectorError::invalid_config(
                    "secret fields must not be passed in source config",
                ));
            }
            Some(_) => {}
        }
    }
    Ok(())
}

pub trait DiscoverSink: Send {
    /// Fails when the table breaks a rule of [`data2dash_protocol::catalog`]. The connector passes
    /// the error on.
    fn push_table<'a>(
        &'a mut self,
        table: DiscoveredTable,
    ) -> BoxFuture<'a, Result<(), ConnectorError>>;
}

/// The refusal of a sort that no index gives.
#[must_use]
pub fn sort_not_allowed() -> ConnectorError {
    ConnectorError::invalid_config("no index gives this order").with_hint(SORT_NOT_ALLOWED)
}

/// One kind of source. `docs/connectors.md` has the rules, and `conformance` checks them.
pub trait Connector: Send + Sync + 'static {
    /// The form, and which fields decide where a password goes.
    fn descriptor(&self) -> ConnectorDescriptor;

    /// Checks the values. The runner has checked with [`check_fields`] before that all keys are
    /// declared.
    fn validate_config(&self, config: &Value) -> Result<(), ConnectorError>;

    fn static_warnings(&self, config: &Value) -> Vec<SourceWarning>;

    /// Checks values that name something in the project, such as an uploaded file. It runs before
    /// the server stores them. With a `source_id`, the source exists and is about to use them.
    fn check_project(
        &self,
        _config: &Value,
        _project: Option<&ProjectDir>,
        _source_id: Option<Uuid>,
    ) -> Result<(), ConnectorError> {
        Ok(())
    }

    fn test_connection<'a>(
        &'a self,
        ctx: &'a ConnectorContext<'a>,
    ) -> BoxFuture<'a, Result<TestSourceAnswer, ConnectorError>>;

    /// Names of tables are unique in their schema, names of columns and foreign keys in their
    /// table. A source without such names, or with the same name twice, gets made-up ones that
    /// stay the same in the next discovery.
    fn discover<'a>(
        &'a self,
        ctx: &'a ConnectorContext<'a>,
        sink: &'a mut dyn DiscoverSink,
    ) -> BoxFuture<'a, Result<DiscoverSummary, ConnectorError>>;

    /// Returns no row after [`MAX_PREVIEW_OFFSET`].
    fn preview_page<'a>(
        &'a self,
        ctx: &'a ConnectorContext<'a>,
        req: &'a PreviewRequest,
    ) -> BoxFuture<'a, Result<PreviewPage, ConnectorError>>;

    /// Whether [`Connector::query`] runs inside `data2dash-worker`.
    fn uses_worker(&self) -> bool {
        false
    }

    /// A page for the browser. It is sorted only by one column, and only when an index of the
    /// source gives that order now. The catalog can be older than the source. A connector that
    /// reads indexes overrides this.
    fn browse_page<'a>(
        &'a self,
        ctx: &'a ConnectorContext<'a>,
        req: &'a PreviewRequest,
    ) -> BoxFuture<'a, Result<PreviewPage, ConnectorError>> {
        if req.sort.is_empty() {
            return self.preview_page(ctx, req);
        }
        Box::pin(async { Err(sort_not_allowed()) })
    }

    fn query<'a>(
        &'a self,
        ctx: &'a ConnectorContext<'a>,
        req: &'a QueryRequest,
        sink: &'a mut dyn ResultSink,
    ) -> BoxFuture<'a, Result<(), ConnectorError>>;
}
