//! PostgreSQL connector (`tokio-postgres` + `rustls`), supporting PostgreSQL 14 and newer.

pub mod discovery;
mod paging;
pub mod query;
pub mod tls;
pub mod types;
pub mod warnings;

use std::time::{Duration, Instant};

use data2dash_protocol::sources::{
    CatalogHierarchy, ConnectionUrlSpec, ConnectorCategory, ConnectorDescriptor,
    ConnectorErrorCode, ConnectorPreset, FieldGroup, FieldKind, FieldSpec, FieldValidation,
    SelectOption, SourceWarning, SqlDialect, TestSourceAnswer, WarningCode, WarningSeverity,
};
use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::connectors::{
    Connector, ConnectorContext, ConnectorError, DiscoverSink, PreviewPage, PreviewRequest,
    QueryChunk, QueryRequest, QuerySummary,
};

/// Minimum supported PostgreSQL major version (`server_version_num`).
pub const MIN_POSTGRES_VERSION_NUM: i32 = 140_000;

/// Ready-to-run SQL snippet creating a read-only PostgreSQL role with only `SELECT` privileges.
///
/// Note: `REVOKE CREATE ON SCHEMA public FROM PUBLIC` is required on PostgreSQL 14 (and earlier)
/// so the new role does not inherit `CREATE` in `public` from `PUBLIC`; it also removes `CREATE`
/// in `public` for other non-owner roles on PostgreSQL 14 (already the default on PostgreSQL 15+).
pub const READ_ONLY_ROLE_SQL: &str = "\
-- Note: on PostgreSQL 14, revoking CREATE from PUBLIC also affects other non-owner roles.\n\
CREATE ROLE data2dash_reader WITH LOGIN PASSWORD 'change-me';\n\
REVOKE CREATE ON SCHEMA public FROM PUBLIC;\n\
GRANT CONNECT ON DATABASE your_database TO data2dash_reader;\n\
GRANT USAGE ON SCHEMA public TO data2dash_reader;\n\
GRANT SELECT ON ALL TABLES IN SCHEMA public TO data2dash_reader;\n\
ALTER DEFAULT PRIVILEGES IN SCHEMA public GRANT SELECT ON TABLES TO data2dash_reader;";

const TEST_CONNECTION_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TlsMode {
    Require,
    Disable,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PostgresConfig {
    pub host: String,
    pub port: u16,
    pub database: String,
    pub username: String,
    pub tls_mode: TlsMode,
    pub ca_cert: Option<String>,
}

impl PostgresConfig {
    pub fn parse(config: &Value) -> Result<Self, ConnectorError> {
        let Some(obj) = config.as_object() else {
            return Err(ConnectorError::invalid_config(
                "postgres config must be a JSON object",
            ));
        };

        let host = parse_host(obj.get("host"))?;
        let port = parse_port(obj.get("port"))?;
        let database = parse_ident_field(obj.get("database"), "database", 128)?;
        let username = parse_ident_field(obj.get("username"), "username", 128)?;
        let tls_mode = parse_tls_mode(obj.get("tls_mode"))?;
        let ca_cert = parse_ca_cert(obj.get("ca_cert"))?;

        if tls_mode == TlsMode::Disable && !tls::is_syntactically_local_host(&host) {
            return Err(ConnectorError::invalid_config(
                "TLS is required for non-local hosts",
            ));
        }
        if let Some(pem) = ca_cert.as_deref() {
            tls::parse_ca_certs(pem)?;
        }

        Ok(Self {
            host,
            port,
            database,
            username,
            tls_mode,
            ca_cert,
        })
    }
}

fn parse_host(value: Option<&Value>) -> Result<String, ConnectorError> {
    let Some(raw) = value.and_then(Value::as_str) else {
        return Err(ConnectorError::invalid_config("host is required"));
    };
    let trimmed = raw.trim();
    let stripped = trimmed
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(trimmed);
    if stripped.is_empty()
        || stripped.len() > 255
        || stripped.starts_with('/')
        || stripped.contains(',')
        || stripped
            .chars()
            .any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(ConnectorError::invalid_config("host is not valid"));
    }
    Ok(stripped.to_owned())
}

fn parse_port(value: Option<&Value>) -> Result<u16, ConnectorError> {
    let Some(value) = value else {
        return Ok(5432);
    };
    let Some(port) = value.as_u64() else {
        return Err(ConnectorError::invalid_config(
            "port must be an integer between 1 and 65535",
        ));
    };
    let Ok(port) = u16::try_from(port) else {
        return Err(ConnectorError::invalid_config(
            "port must be between 1 and 65535",
        ));
    };
    if port == 0 {
        return Err(ConnectorError::invalid_config(
            "port must be between 1 and 65535",
        ));
    }
    Ok(port)
}

fn parse_ident_field(
    value: Option<&Value>,
    name: &str,
    max_chars: usize,
) -> Result<String, ConnectorError> {
    let Some(raw) = value.and_then(Value::as_str) else {
        return Err(ConnectorError::invalid_config(format!(
            "{name} is required"
        )));
    };
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.chars().count() > max_chars
        || trimmed.chars().any(char::is_control)
    {
        return Err(ConnectorError::invalid_config(format!(
            "{name} is not valid"
        )));
    }
    Ok(trimmed.to_owned())
}

fn parse_tls_mode(value: Option<&Value>) -> Result<TlsMode, ConnectorError> {
    let Some(value) = value else {
        return Ok(TlsMode::Require);
    };
    match value.as_str() {
        Some("require") => Ok(TlsMode::Require),
        Some("disable") => Ok(TlsMode::Disable),
        _ => Err(ConnectorError::invalid_config(
            "tls_mode must be 'require' or 'disable'",
        )),
    }
}

fn parse_ca_cert(value: Option<&Value>) -> Result<Option<String>, ConnectorError> {
    let Some(value) = value else {
        return Ok(None);
    };
    if value.is_null() {
        return Ok(None);
    }
    let Some(raw) = value.as_str() else {
        return Err(ConnectorError::invalid_config(
            "ca_cert must be a PEM string",
        ));
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.len() > 32_768 || trimmed.contains('\0') {
        return Err(ConnectorError::invalid_config("ca_cert is too large"));
    }
    Ok(Some(trimmed.to_owned()))
}

pub(crate) fn require_password<'a>(
    ctx: &'a ConnectorContext<'a>,
) -> Result<&'a str, ConnectorError> {
    ctx.secrets
        .get("password")
        .filter(|pw| !pw.is_empty())
        .ok_or_else(|| ConnectorError::missing_secret("missing required source password"))
}

pub(crate) fn tls_disabled_warning() -> SourceWarning {
    SourceWarning {
        code: WarningCode::TlsDisabled,
        severity: WarningSeverity::Warning,
        message_key: "warnings.tls_disabled".to_owned(),
        details: None,
    }
}

#[derive(Default)]
pub struct PostgresConnector;

impl PostgresConnector {
    #[must_use]
    pub fn new() -> Self {
        Self
    }
}

impl Connector for PostgresConnector {
    fn descriptor(&self) -> ConnectorDescriptor {
        ConnectorDescriptor {
            kind: "postgres".to_owned(),
            display_name_key: "connectors.postgres.name".to_owned(),
            description_key: "connectors.postgres.description".to_owned(),
            category: ConnectorCategory::Database,
            dialect: Some(SqlDialect::PostgreSql),
            hierarchy: CatalogHierarchy::DatabaseSchemaTable,
            supports_preview: true,
            supports_query: true,
            fields: vec![
                FieldSpec {
                    key: "host".to_owned(),
                    label_key: "connectors.fields.host".to_owned(),
                    help_key: Some("connectors.postgres.fields.host_help".to_owned()),
                    placeholder: Some("db.example.com".to_owned()),
                    kind: FieldKind::Text,
                    group: FieldGroup::Connection,
                    required: true,
                    secret: false,
                    destination: true,
                    default_value: None,
                    validation: Some(FieldValidation {
                        min: None,
                        max: None,
                        max_length: Some(255),
                        pattern: None,
                    }),
                    options: Vec::new(),
                },
                FieldSpec {
                    key: "port".to_owned(),
                    label_key: "connectors.fields.port".to_owned(),
                    help_key: None,
                    placeholder: Some("5432".to_owned()),
                    kind: FieldKind::Number,
                    group: FieldGroup::Connection,
                    required: true,
                    secret: false,
                    destination: true,
                    default_value: Some(json!(5432)),
                    validation: Some(FieldValidation {
                        min: Some(1),
                        max: Some(65535),
                        max_length: None,
                        pattern: None,
                    }),
                    options: Vec::new(),
                },
                FieldSpec {
                    key: "database".to_owned(),
                    label_key: "connectors.fields.database".to_owned(),
                    help_key: None,
                    placeholder: Some("postgres".to_owned()),
                    kind: FieldKind::Text,
                    group: FieldGroup::Connection,
                    required: true,
                    secret: false,
                    destination: true,
                    default_value: Some(json!("postgres")),
                    validation: Some(FieldValidation {
                        min: None,
                        max: None,
                        max_length: Some(128),
                        pattern: None,
                    }),
                    options: Vec::new(),
                },
                FieldSpec {
                    key: "username".to_owned(),
                    label_key: "connectors.fields.username".to_owned(),
                    help_key: None,
                    placeholder: Some("data2dash_reader".to_owned()),
                    kind: FieldKind::Text,
                    group: FieldGroup::Authentication,
                    required: true,
                    secret: false,
                    destination: false,
                    default_value: None,
                    validation: Some(FieldValidation {
                        min: None,
                        max: None,
                        max_length: Some(128),
                        pattern: None,
                    }),
                    options: Vec::new(),
                },
                FieldSpec {
                    key: "password".to_owned(),
                    label_key: "connectors.fields.password".to_owned(),
                    help_key: None,
                    placeholder: None,
                    kind: FieldKind::Password,
                    group: FieldGroup::Authentication,
                    required: true,
                    secret: true,
                    destination: false,
                    default_value: None,
                    validation: Some(FieldValidation {
                        min: None,
                        max: None,
                        max_length: Some(512),
                        pattern: None,
                    }),
                    options: Vec::new(),
                },
                FieldSpec {
                    key: "tls_mode".to_owned(),
                    label_key: "connectors.fields.tls_mode".to_owned(),
                    help_key: Some("connectors.postgres.fields.tls_mode_help".to_owned()),
                    placeholder: None,
                    kind: FieldKind::Select,
                    group: FieldGroup::Tls,
                    required: true,
                    secret: false,
                    destination: true,
                    default_value: Some(json!("require")),
                    validation: None,
                    options: vec![
                        SelectOption {
                            value: "require".to_owned(),
                            label_key: "connectors.tls_mode.require".to_owned(),
                        },
                        SelectOption {
                            value: "disable".to_owned(),
                            label_key: "connectors.tls_mode.disable".to_owned(),
                        },
                    ],
                },
                FieldSpec {
                    key: "ca_cert".to_owned(),
                    label_key: "connectors.fields.ca_cert".to_owned(),
                    help_key: Some("connectors.postgres.fields.ca_cert_help".to_owned()),
                    placeholder: Some("-----BEGIN CERTIFICATE-----\n...".to_owned()),
                    kind: FieldKind::Textarea,
                    group: FieldGroup::Tls,
                    required: false,
                    secret: false,
                    destination: true,
                    default_value: None,
                    validation: Some(FieldValidation {
                        min: None,
                        max: None,
                        max_length: Some(32_768),
                        pattern: None,
                    }),
                    options: Vec::new(),
                },
            ],
            presets: vec![
                ConnectorPreset {
                    id: "supabase".to_owned(),
                    label_key: "connectors.postgres.presets.supabase".to_owned(),
                    defaults: json!({
                        "port": 5432,
                        "database": "postgres",
                        "tls_mode": "require",
                    }),
                },
                ConnectorPreset {
                    id: "neon".to_owned(),
                    label_key: "connectors.postgres.presets.neon".to_owned(),
                    defaults: json!({
                        "port": 5432,
                        "database": "neondb",
                        "tls_mode": "require",
                    }),
                },
                ConnectorPreset {
                    id: "local".to_owned(),
                    label_key: "connectors.postgres.presets.local".to_owned(),
                    defaults: json!({
                        "host": "127.0.0.1",
                        "port": 5432,
                        "database": "postgres",
                        "tls_mode": "disable",
                    }),
                },
            ],
            connection_url: Some(ConnectionUrlSpec {
                schemes: vec!["postgres".to_owned(), "postgresql".to_owned()],
                field: None,
            }),
            file_input: None,
            read_only_sql: Some(READ_ONLY_ROLE_SQL.to_owned()),
        }
    }

    fn validate_config(&self, config: &Value) -> Result<(), ConnectorError> {
        PostgresConfig::parse(config).map(|_| ())
    }

    fn static_warnings(&self, config: &Value) -> Vec<SourceWarning> {
        match PostgresConfig::parse(config) {
            Ok(cfg) if cfg.tls_mode == TlsMode::Disable => vec![tls_disabled_warning()],
            _ => Vec::new(),
        }
    }

    fn test_connection<'a>(
        &'a self,
        ctx: &'a ConnectorContext<'a>,
    ) -> BoxFuture<'a, Result<TestSourceAnswer, ConnectorError>> {
        Box::pin(async move {
            let cfg = PostgresConfig::parse(ctx.config)?;
            let password = require_password(ctx)?;
            let started = Instant::now();
            let deadline = tokio::time::Instant::from_std(started) + TEST_CONNECTION_TIMEOUT;

            let mut conn =
                tls::connect(&cfg, password, &ctx.cancel, TEST_CONNECTION_TIMEOUT).await?;
            let cancel_handle = conn.cancel_handle.clone();

            let run = async {
                let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
                let tx = tls::begin_read_only_tx(&mut conn.client, remaining).await?;

                let version_row = tx
                    .query_one(
                        "SELECT current_setting('server_version'), current_setting('server_version_num')::int4",
                        &[],
                    )
                    .await
                    .map_err(|err| tls::map_driver_error(&err))?;
                let server_version: String = version_row.get(0);
                let version_num: i32 = version_row.get(1);
                if version_num < MIN_POSTGRES_VERSION_NUM {
                    return Err(ConnectorError::new(
                        ConnectorErrorCode::Unsupported,
                        "PostgreSQL 14 or newer is required",
                    ));
                }

                let mut all_warnings = warnings::collect_warnings(&tx).await?;
                if cfg.tls_mode == TlsMode::Disable {
                    all_warnings.push(tls_disabled_warning());
                }

                let _ = tx.rollback().await;
                let latency_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);

                Ok(TestSourceAnswer {
                    ok: true,
                    server_version: Some(server_version),
                    latency_ms: Some(latency_ms),
                    warnings: all_warnings,
                    error: None,
                })
            };

            tokio::select! {
                res = run => res,
                () = ctx.cancel.cancelled() => {
                    cancel_handle.cancel().await;
                    Err(ConnectorError::cancelled())
                }
                () = tokio::time::sleep_until(deadline) => {
                    cancel_handle.cancel().await;
                    Err(ConnectorError::new(
                        ConnectorErrorCode::NetworkUnreachable,
                        "PostgreSQL connection test timed out",
                    ))
                }
            }
        })
    }

    fn discover<'a>(
        &'a self,
        ctx: &'a ConnectorContext<'a>,
        sink: &'a mut dyn DiscoverSink,
    ) -> BoxFuture<'a, Result<data2dash_protocol::sources::DiscoverSummary, ConnectorError>> {
        Box::pin(async move { discovery::discover(ctx, sink).await })
    }

    fn preview_page<'a>(
        &'a self,
        ctx: &'a ConnectorContext<'a>,
        req: &'a PreviewRequest,
    ) -> BoxFuture<'a, Result<PreviewPage, ConnectorError>> {
        Box::pin(async move { query::preview_page(ctx, req, false).await })
    }

    fn browse_page<'a>(
        &'a self,
        ctx: &'a ConnectorContext<'a>,
        req: &'a PreviewRequest,
    ) -> BoxFuture<'a, Result<PreviewPage, ConnectorError>> {
        Box::pin(async move { query::preview_page(ctx, req, true).await })
    }

    fn query<'a>(
        &'a self,
        ctx: &'a ConnectorContext<'a>,
        req: &'a QueryRequest,
        tx: mpsc::Sender<QueryChunk>,
    ) -> BoxFuture<'a, Result<QuerySummary, ConnectorError>> {
        Box::pin(async move { query::run_query(ctx, req, tx).await })
    }
}
