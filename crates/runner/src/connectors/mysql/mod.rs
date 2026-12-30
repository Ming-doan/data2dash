pub mod config;
pub mod discover;
mod paging;
pub mod query;
pub mod session;
pub mod types;
pub mod warnings;

#[cfg(test)]
mod tests;

use std::time::{Duration, Instant};

use data2dash_protocol::sources::{
    CatalogHierarchy, ConnectionUrlSpec, ConnectorCategory, ConnectorDescriptor, ConnectorPreset,
    DiscoverSummary, SourceWarning, SqlDialect, TestSourceAnswer,
};
use futures_util::future::BoxFuture;
use serde_json::{Value, json};

use self::{
    config::{MysqlConfig, descriptor_fields},
    discover::discover_catalog,
    query::{execute_preview, execute_query},
    session::{disconnect_clean, open_readonly_session_until, run_with_cancel},
    warnings::collect_warnings,
};
use super::{
    Connector, ConnectorContext, ConnectorError, DEFAULT_QUERY_TIMEOUT, DiscoverSink, PreviewPage,
    PreviewRequest, QueryRequest, ResultSink,
};

/// Ready-to-run SQL text shown to users for creating a read-only MySQL/MariaDB login.
pub const READ_ONLY_USER_SQL: &str = "\
CREATE USER 'data2dash_ro'@'%' IDENTIFIED BY 'change-this-strong-password';\n\
GRANT SELECT ON your_database.* TO 'data2dash_ro'@'%';";

/// Overall wall-clock budget for catalog discovery, matching PostgreSQL and SQLite.
const DISCOVER_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Default)]
pub struct MysqlConnector;

impl MysqlConnector {
    #[must_use]
    pub fn new() -> Self {
        Self
    }

    async fn discover_with_timeout(
        &self,
        ctx: &ConnectorContext<'_>,
        sink: &mut dyn DiscoverSink,
        discover_timeout: Duration,
    ) -> Result<DiscoverSummary, ConnectorError> {
        let cfg = MysqlConfig::parse(ctx.config)?;
        let password = load_password(ctx)?;
        let opts = cfg.build_opts(&password)?;
        let kill_opts = opts.clone();
        let stmt_timeout = Duration::from_secs(cfg.query_timeout_secs).min(DEFAULT_QUERY_TIMEOUT);

        let deadline = tokio::time::Instant::now() + discover_timeout;
        let (mut conn, info) =
            open_readonly_session_until(opts, stmt_timeout, deadline, &ctx.cancel).await?;
        let summary = run_with_cancel(
            kill_opts,
            info.connection_id,
            deadline,
            &ctx.cancel,
            "MySQL discovery exceeded timeout",
            async { discover_catalog(&mut conn, &cfg, info.kind, ctx, sink).await },
        )
        .await?;

        disconnect_clean(conn).await;
        Ok(summary)
    }
}

fn load_password(ctx: &ConnectorContext<'_>) -> Result<String, ConnectorError> {
    ctx.secrets
        .get("password")
        .map(ToOwned::to_owned)
        .ok_or_else(|| ConnectorError::missing_secret("missing required source password"))
}

fn preview<'a>(
    ctx: &'a ConnectorContext<'a>,
    req: &'a PreviewRequest,
    browse: bool,
) -> BoxFuture<'a, Result<PreviewPage, ConnectorError>> {
    Box::pin(async move {
        let cfg = MysqlConfig::parse(ctx.config)?;
        let password = load_password(ctx)?;
        let opts = cfg.build_opts(&password)?;
        let kill_opts = opts.clone();
        let timeout = Duration::from_secs(cfg.query_timeout_secs).min(DEFAULT_QUERY_TIMEOUT);

        let deadline = tokio::time::Instant::now() + timeout;
        let (conn, info) =
            open_readonly_session_until(opts, timeout, deadline, &ctx.cancel).await?;
        execute_preview(
            conn,
            &cfg,
            req,
            browse,
            &info,
            &ctx.cancel,
            kill_opts,
            deadline,
        )
        .await
    })
}

impl Connector for MysqlConnector {
    fn descriptor(&self) -> ConnectorDescriptor {
        ConnectorDescriptor {
            kind: "mysql".to_owned(),
            display_name_key: "connectors.mysql.name".to_owned(),
            description_key: "connectors.mysql.description".to_owned(),
            category: ConnectorCategory::Database,
            dialect: Some(SqlDialect::MySql),
            hierarchy: CatalogHierarchy::DatabaseTable,
            supports_preview: true,
            supports_query: true,
            fields: descriptor_fields(),
            presets: vec![ConnectorPreset {
                id: "local".to_owned(),
                label_key: "connectors.presets.local".to_owned(),
                defaults: json!({
                    "host": "127.0.0.1",
                    "port": 3306
                }),
            }],
            connection_url: Some(ConnectionUrlSpec {
                schemes: vec!["mysql".to_owned(), "mariadb".to_owned()],
                field: Some("connection_url".to_owned()),
            }),
            file_input: None,
            read_only_sql: Some(READ_ONLY_USER_SQL.to_owned()),
        }
    }

    fn validate_config(&self, config: &Value) -> Result<(), ConnectorError> {
        MysqlConfig::parse(config).map(|_| ())
    }

    fn static_warnings(&self, config: &Value) -> Vec<SourceWarning> {
        MysqlConfig::parse(config)
            .map(|cfg| cfg.static_warnings())
            .unwrap_or_default()
    }

    fn test_connection<'a>(
        &'a self,
        ctx: &'a ConnectorContext<'a>,
    ) -> BoxFuture<'a, Result<TestSourceAnswer, ConnectorError>> {
        Box::pin(async move {
            let cfg = MysqlConfig::parse(ctx.config)?;
            let password = load_password(ctx)?;
            let opts = cfg.build_opts(&password)?;
            let kill_opts = opts.clone();
            let timeout = Duration::from_secs(cfg.query_timeout_secs).min(DEFAULT_QUERY_TIMEOUT);

            let started = Instant::now();
            let deadline = tokio::time::Instant::now() + timeout;
            let (mut conn, info) =
                open_readonly_session_until(opts, timeout, deadline, &ctx.cancel).await?;

            let warnings = run_with_cancel(
                kill_opts,
                info.connection_id,
                deadline,
                &ctx.cancel,
                "MySQL connection check exceeded timeout",
                async {
                    collect_warnings(
                        &mut conn,
                        info.kind,
                        cfg.database.as_deref(),
                        cfg.static_warnings(),
                    )
                    .await
                },
            )
            .await?;

            disconnect_clean(conn).await;

            Ok(TestSourceAnswer {
                ok: true,
                server_version: Some(info.version),
                latency_ms: Some(u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)),
                warnings,
                error: None,
            })
        })
    }

    fn discover<'a>(
        &'a self,
        ctx: &'a ConnectorContext<'a>,
        sink: &'a mut dyn DiscoverSink,
    ) -> BoxFuture<'a, Result<DiscoverSummary, ConnectorError>> {
        Box::pin(async move {
            self.discover_with_timeout(ctx, sink, DISCOVER_TIMEOUT)
                .await
        })
    }

    fn preview_page<'a>(
        &'a self,
        ctx: &'a ConnectorContext<'a>,
        req: &'a PreviewRequest,
    ) -> BoxFuture<'a, Result<PreviewPage, ConnectorError>> {
        preview(ctx, req, false)
    }

    fn browse_page<'a>(
        &'a self,
        ctx: &'a ConnectorContext<'a>,
        req: &'a PreviewRequest,
    ) -> BoxFuture<'a, Result<PreviewPage, ConnectorError>> {
        preview(ctx, req, true)
    }

    fn query<'a>(
        &'a self,
        ctx: &'a ConnectorContext<'a>,
        req: &'a QueryRequest,
        sink: &'a mut dyn ResultSink,
    ) -> BoxFuture<'a, Result<(), ConnectorError>> {
        Box::pin(async move {
            let cfg = MysqlConfig::parse(ctx.config)?;
            let password = load_password(ctx)?;
            let opts = cfg.build_opts(&password)?;
            let kill_opts = opts.clone();
            let timeout = req
                .clamped_timeout()
                .min(Duration::from_secs(cfg.query_timeout_secs));
            let deadline = tokio::time::Instant::now() + timeout;

            let (conn, info) =
                open_readonly_session_until(opts, timeout, deadline, &ctx.cancel).await?;
            execute_query(conn, req, &info, sink, &ctx.cancel, kill_opts, deadline).await
        })
    }
}
