//! Core WP2 MCP tools: catalog search/describe, SQL validation/execution/saving, visualization,
//! and user clarification (`ask_user`).

use std::{collections::BTreeMap, sync::Arc, time::Duration};

use data2dash_protocol::{
    CallError,
    agent_tools::{
        AgentDescribeTables, AgentGetSource, AgentRecordQueryRun, AgentSaveQuery,
        AgentSearchColumns, ArtifactKind, ChartKind, ChartSpec, NumberFormat,
    },
    agents::TurnEvent,
    queries::{
        DEFAULT_QUERY_MAX_BYTES, DEFAULT_QUERY_MAX_ROWS, DEFAULT_QUERY_TIMEOUT_SECS, DateRange,
        EndState, MAX_PAGE_ROWS, MAX_QUERY_SQL_BYTES, MAX_QUERY_TIMEOUT_SECS,
        MIN_QUERY_TIMEOUT_SECS, ParamValue, QueryColumn, ResultHeader, RunEnd, RunError, RunOwner,
        RunParams,
    },
    sources::SqlDialect,
};
use data2dash_sqlguard::Dialect;
use futures_util::future::BoxFuture;
use rmcp::{
    handler::server::common::schema_for_input,
    model::{CallToolResult, ContentBlock, JsonObject, Tool, ToolAnnotations},
};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;
use time::{Date, macros::format_description};
use uuid::Uuid;

use super::{
    format::{
        MAX_SUMMARY_ROWS, format_described_tables, format_query_result, format_search_results,
    },
    host::{ToolExecutionContext, ToolGroup},
};
use crate::{
    connectors::{
        Connector, check_fields,
        source_secrets::{SecretBinding, SourceSecretError},
    },
    queries::{
        RunSource, RunSpec,
        params::{bind_query, map_guard_run_error},
    },
};

const RPC_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_ASK_OPTIONS: usize = 6;
const MAX_ASK_QUESTION_CHARS: usize = 2_000;
const DATE_FMT: &[time::format_description::FormatItem<'static>] =
    format_description!("[year]-[month]-[day]");

pub struct CoreToolGroup;

#[derive(Deserialize, JsonSchema)]
struct SearchColumnsInput {
    /// Words to match against table names, column names, comments, and descriptions.
    query: String,
    /// Optional source UUID to restrict the search to one source in the project.
    #[serde(default)]
    source_id: Option<Uuid>,
    /// Maximum number of column matches to return (1..=100, default 50).
    #[serde(default)]
    limit: Option<u32>,
}

#[derive(Deserialize, JsonSchema)]
struct DescribeTablesInput {
    /// Table names (`table`, `schema.table`, or `database.schema.table`) to describe.
    tables: Vec<String>,
    /// Optional source UUID to filter tables to one source.
    #[serde(default)]
    source_id: Option<Uuid>,
}

#[derive(Clone, Deserialize, JsonSchema)]
#[serde(untagged)]
enum ToolParamInput {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Text(String),
}

impl ToolParamInput {
    fn into_param_value(self) -> ParamValue {
        match self {
            Self::Null => ParamValue::Null,
            Self::Bool(b) => ParamValue::Boolean(b),
            Self::Int(n) => ParamValue::Integer(n.to_string()),
            Self::Float(f) => ParamValue::Decimal(f.to_string()),
            Self::Text(s) => ParamValue::Text(s),
        }
    }
}

#[derive(Deserialize, JsonSchema)]
struct ValidateSqlInput {
    /// Source UUID in the current project.
    source_id: Uuid,
    /// Single read-only SELECT or WITH ... SELECT query with optional `:name` parameters.
    sql: String,
    /// Optional named parameter values to validate alongside the SQL.
    #[serde(default)]
    params: Option<BTreeMap<String, ToolParamInput>>,
    /// Optional inclusive start date (`YYYY-MM-DD`) for `:date_from`.
    #[serde(default)]
    date_from: Option<String>,
    /// Optional inclusive end date (`YYYY-MM-DD`) for `:date_to` -> `:date_before`.
    #[serde(default)]
    date_to: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
struct RunQueryInput {
    /// Source UUID in the current project.
    source_id: Uuid,
    /// Single read-only SELECT or WITH ... SELECT query with optional `:name` parameters.
    sql: String,
    /// Optional named parameter values (never use `date_from` or `date_before` here; use `date_from`/`date_to` fields).
    #[serde(default)]
    params: Option<BTreeMap<String, ToolParamInput>>,
    /// Optional inclusive start date (`YYYY-MM-DD`) bound to `:date_from`.
    #[serde(default)]
    date_from: Option<String>,
    /// Optional inclusive end date (`YYYY-MM-DD`); `:date_before` is bound to `date_to + 1 day`.
    #[serde(default)]
    date_to: Option<String>,
    /// Optional timeout in seconds (1..=300, default 30).
    #[serde(default)]
    timeout_secs: Option<u32>,
}

#[derive(Deserialize, JsonSchema)]
struct SaveQueryInput {
    /// Source UUID in the current project.
    source_id: Uuid,
    /// Saved query identifier matching `^[A-Za-z_][A-Za-z0-9_]{0,62}$`.
    name: String,
    /// Read-only SQL query to save.
    sql: String,
    /// Optional short description of what this query measures.
    #[serde(default)]
    description: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
struct ShowTableInput {
    /// Run ID returned by `run_query`.
    run_id: Uuid,
    /// Short title displayed above the table.
    title: String,
    /// Optional subset/order of column names from the query result.
    #[serde(default)]
    columns: Option<Vec<String>>,
    /// Optional saved query ID linked to this table.
    #[serde(default)]
    saved_query_id: Option<Uuid>,
}

#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum ToolChartKind {
    Table,
    Number,
    Line,
    Bar,
    Area,
    Pie,
    Scatter,
    Heatmap,
}

impl From<ToolChartKind> for ChartKind {
    fn from(value: ToolChartKind) -> Self {
        match value {
            ToolChartKind::Table => Self::Table,
            ToolChartKind::Number => Self::Number,
            ToolChartKind::Line => Self::Line,
            ToolChartKind::Bar => Self::Bar,
            ToolChartKind::Area => Self::Area,
            ToolChartKind::Pie => Self::Pie,
            ToolChartKind::Scatter => Self::Scatter,
            ToolChartKind::Heatmap => Self::Heatmap,
        }
    }
}

#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum ToolNumberFormat {
    Plain,
    Currency,
    Percent,
}

impl From<ToolNumberFormat> for NumberFormat {
    fn from(value: ToolNumberFormat) -> Self {
        match value {
            ToolNumberFormat::Plain => Self::Plain,
            ToolNumberFormat::Currency => Self::Currency,
            ToolNumberFormat::Percent => Self::Percent,
        }
    }
}

#[derive(Deserialize, JsonSchema)]
struct ShowChartInput {
    /// Run ID returned by `run_query`.
    run_id: Uuid,
    /// Short chart title shown to the user.
    title: String,
    /// Visualization type.
    kind: ToolChartKind,
    /// Optional ordered column names included in the chart data.
    #[serde(default)]
    columns: Option<Vec<String>>,
    /// X-axis or category column name.
    #[serde(default)]
    x: Option<String>,
    /// Y-axis or series numeric column names.
    #[serde(default)]
    y: Vec<String>,
    /// Optional grouping/series column name.
    #[serde(default)]
    series: Option<String>,
    /// Value column name (used by `number`, `pie`, `heatmap`).
    #[serde(default)]
    value: Option<String>,
    /// Optional X-axis label.
    #[serde(default)]
    x_label: Option<String>,
    /// Optional Y-axis label.
    #[serde(default)]
    y_label: Option<String>,
    /// Stack series on `bar` or `area` charts.
    #[serde(default)]
    stacked: Option<bool>,
    /// Display formatting for numeric values.
    #[serde(default)]
    format: Option<ToolNumberFormat>,
    /// Optional saved query ID linked to this chart.
    #[serde(default)]
    saved_query_id: Option<Uuid>,
}

#[derive(Deserialize, JsonSchema)]
struct AskUserInput {
    /// Clear, concise question for the user.
    question: String,
    /// Optional list of up to 6 short suggested answer choices.
    #[serde(default)]
    options: Vec<String>,
}

fn make_tool<T: JsonSchema + 'static>(
    name: &'static str,
    description: &'static str,
    read_only: bool,
) -> Tool {
    let schema = schema_for_input::<T>().expect("valid tool JSON schema");
    Tool::new(name, description, schema).with_annotations(
        ToolAnnotations::new()
            .read_only(read_only)
            .destructive(false)
            .open_world(false),
    )
}

fn err_text(msg: impl Into<String>) -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(msg.into())])
}

fn ok_text(msg: impl Into<String>) -> CallToolResult {
    CallToolResult::success(vec![ContentBlock::text(msg.into())])
}

fn parse_args<T: serde::de::DeserializeOwned>(args: JsonObject) -> Result<T, CallToolResult> {
    serde_json::from_value(Value::Object(args))
        .map_err(|err| err_text(format!("Invalid tool arguments: {err}")))
}

fn map_peer_error(err: CallError) -> String {
    match err {
        CallError::Disconnected => "The runner is offline from the server.".to_owned(),
        CallError::Busy | CallError::TooSlow => "The server connection is busy.".to_owned(),
        CallError::DeadlineExceeded => "The server timed out answering this request.".to_owned(),
        CallError::TooLarge => "The request or response exceeded protocol limits.".to_owned(),
        CallError::InvalidAnswer => "The server returned an unexpected response.".to_owned(),
        CallError::Failed(failure) => format!("{}: {}", failure.code, failure.message),
    }
}

fn resolve_dialect(
    connectors: &crate::connectors::ConnectorRegistry,
    kind: &str,
) -> Result<(Arc<dyn Connector>, Dialect), CallToolResult> {
    let connector = connectors.get(kind).ok_or_else(|| {
        err_text(format!(
            "Connector '{kind}' is not available on this runner."
        ))
    })?;
    let descriptor = connector.descriptor();
    if !descriptor.supports_query {
        return Err(err_text(format!(
            "Source kind '{kind}' does not support SQL queries."
        )));
    }
    let Some(sql_dialect) = descriptor.dialect else {
        return Err(err_text(format!(
            "Source kind '{kind}' does not define a SQL dialect."
        )));
    };
    let dialect = match sql_dialect {
        SqlDialect::PostgreSql => Dialect::PostgreSql,
        SqlDialect::MySql => Dialect::MySql,
        SqlDialect::Sqlite => Dialect::Sqlite,
        SqlDialect::DuckDb => Dialect::DuckDb,
    };
    Ok((connector, dialect))
}

fn build_run_params(
    params: Option<BTreeMap<String, ToolParamInput>>,
    date_from: Option<String>,
    date_to: Option<String>,
) -> Result<RunParams, CallToolResult> {
    let values = params
        .unwrap_or_default()
        .into_iter()
        .map(|(k, v)| (k, v.into_param_value()))
        .collect();
    let date_range = match (date_from, date_to) {
        (None, None) => None,
        (Some(_), None) | (None, Some(_)) => {
            return Err(err_text(
                "Provide both date_from and date_to (YYYY-MM-DD) when specifying a date range.",
            ));
        }
        (Some(from), Some(to)) => {
            let from = Date::parse(from.trim(), DATE_FMT)
                .map_err(|_| err_text("date_from must be formatted as YYYY-MM-DD."))?;
            let to = Date::parse(to.trim(), DATE_FMT)
                .map_err(|_| err_text("date_to must be formatted as YYYY-MM-DD."))?;
            Some(DateRange { from, to })
        }
    };
    Ok(RunParams { values, date_range })
}

fn format_run_error(err: &RunError) -> String {
    match err.position {
        Some(pos) => format!(
            "SQL error ({}) at line {}, column {}: {}",
            err.code, pos.line, pos.column, err.message
        ),
        None => format!("Query error ({}): {}", err.code, err.message),
    }
}

fn read_result_summary(
    ctx: &ToolExecutionContext<'_>,
    run_id: Uuid,
) -> Result<(Vec<QueryColumn>, Vec<Vec<Value>>), String> {
    let mut columns: Option<Vec<QueryColumn>> = None;
    let mut rows: Vec<Vec<Value>> = Vec::new();
    let mut offset = 0u64;

    loop {
        let opened = ctx
            .host
            .queries()
            .open_page(ctx.project_id, run_id, offset, MAX_PAGE_ROWS)
            .map_err(|e| e.to_string())?;
        let next_offset = opened.page.next_offset;
        let complete = opened.page.complete;
        let raw = opened.read_all_bytes().map_err(|e| e.to_string())?;
        let text =
            String::from_utf8(raw).map_err(|_| "query result was not valid UTF-8".to_owned())?;
        let mut lines = text.lines();
        if let Some(header_line) = lines.next()
            && columns.is_none()
        {
            let header: ResultHeader = serde_json::from_str(header_line)
                .map_err(|_| "invalid query result header".to_owned())?;
            columns = Some(header.columns);
        }
        for line in lines {
            if rows.len() >= MAX_SUMMARY_ROWS {
                break;
            }
            let row: Vec<Value> =
                serde_json::from_str(line).map_err(|_| "invalid query result row".to_owned())?;
            rows.push(row);
        }
        if rows.len() >= MAX_SUMMARY_ROWS || !complete {
            break;
        }
        match next_offset {
            Some(next) if next > offset => offset = next,
            _ => break,
        }
    }

    Ok((columns.unwrap_or_default(), rows))
}

fn read_result_columns(
    ctx: &ToolExecutionContext<'_>,
    run_id: Uuid,
) -> Result<Vec<QueryColumn>, CallToolResult> {
    let opened = ctx
        .host
        .queries()
        .open_page(ctx.project_id, run_id, 0, 1)
        .map_err(|err| {
            err_text(format!(
                "Query result {run_id} is unavailable in this project ({err}). Run the query first."
            ))
        })?;
    let raw = opened
        .read_all_bytes()
        .map_err(|err| err_text(format!("Failed to read query columns: {err}")))?;
    let text =
        String::from_utf8(raw).map_err(|_| err_text("Query result header was not valid UTF-8."))?;
    let Some(header_line) = text.lines().next() else {
        return Err(err_text("Query result header is empty."));
    };
    let header: ResultHeader =
        serde_json::from_str(header_line).map_err(|_| err_text("Invalid query result header."))?;
    Ok(header.columns)
}

impl ToolGroup for CoreToolGroup {
    fn name(&self) -> &'static str {
        "core"
    }

    fn tools(&self) -> Vec<Tool> {
        vec![
            make_tool::<SearchColumnsInput>(
                "search_columns",
                "Search table and column names, comments, and descriptions across the current project.",
                true,
            ),
            make_tool::<DescribeTablesInput>(
                "describe_tables",
                "Describe columns, data types, keys, and foreign keys for one or more tables in the current project.",
                true,
            ),
            make_tool::<ValidateSqlInput>(
                "validate_sql",
                "Validate that a SQL query is a safe read-only SELECT for the target source dialect and report exact line/column errors.",
                true,
            ),
            make_tool::<RunQueryInput>(
                "run_query",
                "Execute a read-only SQL query against a source in the current project. Returns up to 50 sample rows (<= 20 KB) and column summaries; full rows stay on the runner.",
                true,
            ),
            make_tool::<SaveQueryInput>(
                "save_query",
                "Save or update a named read-only SQL query in the current project.",
                false,
            ),
            make_tool::<ShowTableInput>(
                "show_table",
                "Display a query result as an interactive table in the chat UI using its run_id.",
                true,
            ),
            make_tool::<ShowChartInput>(
                "show_chart",
                "Display a query result as a chart (number, line, bar, area, pie, scatter, heatmap) in the chat UI using its run_id.",
                true,
            ),
            make_tool::<AskUserInput>(
                "ask_user",
                "Ask the user a clarifying or confirmation question and wait for their next message. Stops further tool calls in this turn.",
                true,
            ),
        ]
    }

    fn has_tool(&self, name: &str) -> bool {
        matches!(
            name,
            "search_columns"
                | "describe_tables"
                | "validate_sql"
                | "run_query"
                | "save_query"
                | "show_table"
                | "show_chart"
                | "ask_user"
        )
    }

    fn call<'a>(
        &'a self,
        name: &'a str,
        arguments: JsonObject,
        ctx: ToolExecutionContext<'a>,
    ) -> Option<BoxFuture<'a, CallToolResult>> {
        match name {
            "search_columns" => Some(Box::pin(call_search_columns(arguments, ctx))),
            "describe_tables" => Some(Box::pin(call_describe_tables(arguments, ctx))),
            "validate_sql" => Some(Box::pin(call_validate_sql(arguments, ctx))),
            "run_query" => Some(Box::pin(call_run_query(arguments, ctx))),
            "save_query" => Some(Box::pin(call_save_query(arguments, ctx))),
            "show_table" => Some(Box::pin(call_show_table(arguments, ctx))),
            "show_chart" => Some(Box::pin(call_show_chart(arguments, ctx))),
            "ask_user" => Some(Box::pin(call_ask_user(arguments, ctx))),
            _ => None,
        }
    }
}

async fn rpc<R: data2dash_protocol::Request>(
    ctx: &ToolExecutionContext<'_>,
    req: R,
) -> Result<R::Answer, CallToolResult> {
    let peer = ctx.host.peer().map_err(err_text)?;
    let call = peer
        .call(req, RPC_TIMEOUT)
        .await
        .map_err(|err| err_text(map_peer_error(err)))?;
    call.answer()
        .await
        .map_err(|err| err_text(map_peer_error(err)))
}

async fn call_search_columns(args: JsonObject, ctx: ToolExecutionContext<'_>) -> CallToolResult {
    let input: SearchColumnsInput = match parse_args(args) {
        Ok(v) => v,
        Err(e) => return e,
    };
    if input.query.trim().is_empty() {
        return err_text("Provide one or more search words in `query`.");
    }
    let answer = match rpc(
        &ctx,
        AgentSearchColumns {
            project_id: ctx.project_id,
            user_id: ctx.user_id,
            query: input.query,
            source_id: input.source_id,
            limit: input.limit,
        },
    )
    .await
    {
        Ok(a) => a,
        Err(e) => return e,
    };
    ok_text(format_search_results(&answer.matches, answer.truncated))
}

async fn call_describe_tables(args: JsonObject, ctx: ToolExecutionContext<'_>) -> CallToolResult {
    let input: DescribeTablesInput = match parse_args(args) {
        Ok(v) => v,
        Err(e) => return e,
    };
    if input.tables.is_empty() {
        return err_text("Provide at least one table name in `tables`.");
    }
    let answer = match rpc(
        &ctx,
        AgentDescribeTables {
            project_id: ctx.project_id,
            user_id: ctx.user_id,
            source_id: input.source_id,
            tables: input.tables,
        },
    )
    .await
    {
        Ok(a) => a,
        Err(e) => return e,
    };
    ok_text(format_described_tables(&answer.tables))
}

async fn call_validate_sql(args: JsonObject, ctx: ToolExecutionContext<'_>) -> CallToolResult {
    let input: ValidateSqlInput = match parse_args(args) {
        Ok(v) => v,
        Err(e) => return e,
    };
    if input.sql.len() > MAX_QUERY_SQL_BYTES {
        return err_text("SQL query exceeds the 64 KiB byte limit.");
    }
    let source = match rpc(
        &ctx,
        AgentGetSource {
            project_id: ctx.project_id,
            source_id: input.source_id,
            user_id: ctx.user_id,
        },
    )
    .await
    {
        Ok(s) => s,
        Err(e) => return e,
    };
    let (_, dialect) = match resolve_dialect(ctx.host.connectors(), &source.kind) {
        Ok(v) => v,
        Err(e) => return e,
    };

    let has_explicit_params =
        input.params.is_some() || input.date_from.is_some() || input.date_to.is_some();
    if has_explicit_params {
        let run_params = match build_run_params(input.params, input.date_from, input.date_to) {
            Ok(p) => p,
            Err(e) => return e,
        };
        match bind_query(&input.sql, dialect, &run_params) {
            Ok(bound) => ok_text(format!(
                "Valid read-only {} SQL. Tables: [{}], parameters: [{}], has_limit: {}.",
                source.kind,
                bound.query.checked().tables().join(", "),
                bound.query.placeholders().join(", "),
                bound.query.checked().has_limit(),
            )),
            Err(err) => err_text(format_run_error(&err)),
        }
    } else {
        match data2dash_sqlguard::check_with_params(&input.sql, dialect) {
            Ok(checked) => ok_text(format!(
                "Valid read-only {} SQL. Tables: [{}], parameters: [{}], has_limit: {}.",
                source.kind,
                checked.checked().tables().join(", "),
                checked.placeholders().join(", "),
                checked.checked().has_limit(),
            )),
            Err(err) => err_text(format_run_error(&map_guard_run_error(err))),
        }
    }
}

async fn call_run_query(args: JsonObject, ctx: ToolExecutionContext<'_>) -> CallToolResult {
    let input: RunQueryInput = match parse_args(args) {
        Ok(v) => v,
        Err(e) => return e,
    };
    if input.sql.len() > MAX_QUERY_SQL_BYTES {
        return err_text("SQL query exceeds the 64 KiB byte limit.");
    }
    if input.sql.contains('\0') {
        return err_text("SQL query must not contain NUL bytes.");
    }
    let timeout_secs = input
        .timeout_secs
        .unwrap_or(DEFAULT_QUERY_TIMEOUT_SECS)
        .clamp(MIN_QUERY_TIMEOUT_SECS, MAX_QUERY_TIMEOUT_SECS);
    let run_params = match build_run_params(input.params, input.date_from, input.date_to) {
        Ok(p) => p,
        Err(e) => return e,
    };

    let source = match rpc(
        &ctx,
        AgentGetSource {
            project_id: ctx.project_id,
            source_id: input.source_id,
            user_id: ctx.user_id,
        },
    )
    .await
    {
        Ok(s) => s,
        Err(e) => return e,
    };
    let (connector, dialect) = match resolve_dialect(ctx.host.connectors(), &source.kind) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let descriptor = connector.descriptor();
    if let Err(err) = check_fields(&descriptor, &source.config)
        .and_then(|()| connector.validate_config(&source.config))
    {
        return err_text(format!("Source configuration invalid: {}", err.message));
    }
    let project_dir = ctx.host.projects().get(ctx.project_id).ok().flatten();
    if let Err(err) =
        connector.check_project(&source.config, project_dir.as_ref(), Some(source.source_id))
    {
        return err_text(format!("Source configuration invalid: {}", err.message));
    }
    let binding = SecretBinding::new(ctx.project_id, &descriptor, &source.config);
    let secrets = match ctx.host.source_secrets().load(source.source_id, &binding) {
        Ok(secrets) => secrets,
        Err(SourceSecretError::OtherUse) => {
            return err_text("Source secret is missing or bound to different settings.");
        }
        Err(SourceSecretError::Deleted) => return err_text("Source was deleted."),
        Err(SourceSecretError::Invalid) => {
            return err_text("Runner could not decrypt the source secret.");
        }
        Err(SourceSecretError::Store(err)) => {
            return err_text(format!("Failed to load source secret: {err}"));
        }
    };

    let bound = match bind_query(&input.sql, dialect, &run_params) {
        Ok(b) => b,
        Err(err) => return err_text(format_run_error(&err)),
    };
    let param_info = bound.info.clone();

    let run_id = Uuid::now_v7();
    let owner = ctx
        .user_id
        .map_or(RunOwner::System, |id| RunOwner::User { id });
    let handle = match ctx.host.queries().submit(RunSpec {
        run_id,
        project_id: ctx.project_id,
        owner,
        timeout_secs,
        max_rows: DEFAULT_QUERY_MAX_ROWS,
        max_bytes: DEFAULT_QUERY_MAX_BYTES,
        source: RunSource {
            connector,
            source_id: Some(source.source_id),
            config: source.config,
            secrets,
            project_dir,
            query: bound,
        },
    }) {
        Ok(handle) => handle,
        Err(err) => return err_text(format_run_error(&err)),
    };

    let (_, mut waiter) = handle.split();
    let end: RunEnd = tokio::select! {
        end = waiter.wait_end() => end,
        () = ctx.cancel.cancelled() => {
            let _ = ctx.host.queries().cancel(ctx.project_id, run_id);
            waiter.wait_end().await
        }
    };

    // Recording to server `query_runs` also re-checks current user query access before returning rows.
    if let Err(err_res) = rpc(
        &ctx,
        AgentRecordQueryRun {
            run_id,
            project_id: ctx.project_id,
            source_id: source.source_id,
            started_by: ctx.user_id,
            sql: input.sql.clone(),
            parameters: param_info,
            state: end.state,
            row_count: end.rows,
            byte_count: end.bytes,
            cut: end.cut,
            error: end.error.clone(),
            timeout_secs,
            elapsed_ms: end.elapsed_ms,
        },
    )
    .await
    {
        tracing::warn!("agent.record_query_run refused: {err_res:?}");
        return err_res;
    }

    if end.state != EndState::Succeeded {
        return match end.error {
            Some(err) => err_text(format_run_error(&err)),
            None => err_text(format!("Query ended with state {:?}.", end.state)),
        };
    }

    ctx.turn_state
        .record_run(run_id, source.source_id, input.sql);

    match read_result_summary(&ctx, run_id) {
        Ok((columns, rows)) => ok_text(format_query_result(run_id, &end, &columns, &rows)),
        Err(err) => err_text(format!(
            "Query ran (run_id {run_id}) but summary failed: {err}"
        )),
    }
}

async fn call_save_query(args: JsonObject, ctx: ToolExecutionContext<'_>) -> CallToolResult {
    let input: SaveQueryInput = match parse_args(args) {
        Ok(v) => v,
        Err(e) => return e,
    };
    if input.sql.len() > MAX_QUERY_SQL_BYTES {
        return err_text("SQL query exceeds the 64 KiB byte limit.");
    }
    let source = match rpc(
        &ctx,
        AgentGetSource {
            project_id: ctx.project_id,
            source_id: input.source_id,
            user_id: ctx.user_id,
        },
    )
    .await
    {
        Ok(s) => s,
        Err(e) => return e,
    };
    let (_, dialect) = match resolve_dialect(ctx.host.connectors(), &source.kind) {
        Ok(v) => v,
        Err(e) => return e,
    };
    if let Err(err) = data2dash_sqlguard::check_with_params(&input.sql, dialect) {
        return err_text(format_run_error(&map_guard_run_error(err)));
    }

    let last_run_id = ctx
        .turn_state
        .find_matching_run(input.source_id, &input.sql);
    let last_run_ok = last_run_id.is_some();

    let saved = match rpc(
        &ctx,
        AgentSaveQuery {
            idempotency_key: Uuid::now_v7(),
            project_id: ctx.project_id,
            source_id: input.source_id,
            user_id: ctx.user_id,
            name: input.name,
            sql: input.sql,
            description: input.description,
            last_run_id,
            last_run_ok,
        },
    )
    .await
    {
        Ok(s) => s,
        Err(e) => return e,
    };

    ok_text(format!(
        "Saved query '{}' (saved_query_id: {}, last_run_ok: {}).",
        saved.name, saved.saved_query_id, saved.last_run_ok
    ))
}

async fn call_show_table(args: JsonObject, ctx: ToolExecutionContext<'_>) -> CallToolResult {
    let input: ShowTableInput = match parse_args(args) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let title = input.title.trim().to_owned();
    if title.is_empty() {
        return err_text("Provide a non-empty `title` for the table.");
    }

    let result_cols = match read_result_columns(&ctx, input.run_id) {
        Ok(cols) => cols,
        Err(e) => return e,
    };
    let available: Vec<String> = result_cols.into_iter().map(|c| c.name).collect();
    let columns = match input.columns {
        Some(req_cols) if !req_cols.is_empty() => {
            for col in &req_cols {
                if !available.iter().any(|a| a == col) {
                    return err_text(format!(
                        "Column '{col}' does not exist in run {}. Available columns: [{}].",
                        input.run_id,
                        available.join(", ")
                    ));
                }
            }
            req_cols
        }
        _ => available,
    };

    let spec = ChartSpec {
        kind: ChartKind::Table,
        title: Some(title.clone()),
        columns,
        x: None,
        y: Vec::new(),
        series: None,
        value: None,
        x_label: None,
        y_label: None,
        stacked: None,
        format: None,
    };

    if ctx
        .events
        .send(TurnEvent::Artifact {
            kind: ArtifactKind::Table,
            run_id: input.run_id,
            saved_query_id: input.saved_query_id,
            title: title.clone(),
            spec: Box::new(spec),
        })
        .await
        .is_err()
    {
        return err_text("The turn ended before the table could be displayed.");
    }

    ok_text(format!(
        "Displayed table '{title}' for run_id {} in the chat.",
        input.run_id
    ))
}

async fn call_show_chart(args: JsonObject, ctx: ToolExecutionContext<'_>) -> CallToolResult {
    let input: ShowChartInput = match parse_args(args) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let title = input.title.trim().to_owned();
    if title.is_empty() {
        return err_text("Provide a non-empty `title` for the chart.");
    }

    let result_cols = match read_result_columns(&ctx, input.run_id) {
        Ok(cols) => cols,
        Err(e) => return e,
    };
    let available: Vec<String> = result_cols.into_iter().map(|c| c.name).collect();
    let has_col = |name: &str| available.iter().any(|a| a == name);

    let check_opt = |field: &str, val: Option<&String>| -> Result<(), CallToolResult> {
        if let Some(col) = val
            && !has_col(col)
        {
            return Err(err_text(format!(
                "Field `{field}` references unknown column '{col}'. Available columns: [{}].",
                available.join(", ")
            )));
        }
        Ok(())
    };

    if let Err(e) = check_opt("x", input.x.as_ref())
        .and_then(|()| check_opt("series", input.series.as_ref()))
        .and_then(|()| check_opt("value", input.value.as_ref()))
    {
        return e;
    }
    for col in &input.y {
        if !has_col(col) {
            return err_text(format!(
                "Field `y` references unknown column '{col}'. Available columns: [{}].",
                available.join(", ")
            ));
        }
    }

    let kind: ChartKind = input.kind.into();
    match kind {
        ChartKind::Table => {}
        ChartKind::Number => {
            if input.value.is_none() && input.y.is_empty() && available.len() != 1 {
                return err_text("Chart kind `number` requires `value` column.");
            }
        }
        ChartKind::Line | ChartKind::Bar | ChartKind::Area | ChartKind::Scatter => {
            if input.x.is_none() || input.y.is_empty() {
                return err_text(format!(
                    "Chart kind `{:?}` requires `x` and at least one `y` column.",
                    kind
                ));
            }
        }
        ChartKind::Pie => {
            if input.x.is_none() || (input.value.is_none() && input.y.is_empty()) {
                return err_text("Chart kind `pie` requires `x` and `value` (or `y`) columns.");
            }
        }
        ChartKind::Heatmap => {
            if input.x.is_none() || input.y.is_empty() || input.value.is_none() {
                return err_text("Chart kind `heatmap` requires `x`, `y`, and `value` columns.");
            }
        }
    }

    let columns = match input.columns {
        Some(req_cols) if !req_cols.is_empty() => {
            for col in &req_cols {
                if !has_col(col) {
                    return err_text(format!(
                        "Column '{col}' does not exist in run {}. Available columns: [{}].",
                        input.run_id,
                        available.join(", ")
                    ));
                }
            }
            req_cols
        }
        _ => available,
    };

    let spec = ChartSpec {
        kind,
        title: Some(title.clone()),
        columns,
        x: input.x,
        y: input.y,
        series: input.series,
        value: input.value,
        x_label: input.x_label,
        y_label: input.y_label,
        stacked: input.stacked,
        format: input.format.map(Into::into),
    };

    let artifact_kind = if kind == ChartKind::Table {
        ArtifactKind::Table
    } else {
        ArtifactKind::Chart
    };
    if ctx
        .events
        .send(TurnEvent::Artifact {
            kind: artifact_kind,
            run_id: input.run_id,
            saved_query_id: input.saved_query_id,
            title: title.clone(),
            spec: Box::new(spec),
        })
        .await
        .is_err()
    {
        return err_text("The turn ended before the chart could be displayed.");
    }

    ok_text(format!(
        "Displayed chart '{title}' for run_id {} in the chat.",
        input.run_id
    ))
}

async fn call_ask_user(args: JsonObject, ctx: ToolExecutionContext<'_>) -> CallToolResult {
    let input: AskUserInput = match parse_args(args) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let question = input
        .question
        .trim()
        .chars()
        .take(MAX_ASK_QUESTION_CHARS)
        .collect::<String>();
    if question.is_empty() {
        return err_text("Provide a non-empty `question` for the user.");
    }
    let options: Vec<String> = input
        .options
        .into_iter()
        .map(|opt| opt.trim().chars().take(120).collect::<String>())
        .filter(|opt| !opt.is_empty())
        .take(MAX_ASK_OPTIONS)
        .collect();

    if !ctx.turn_state.try_mark_asked_user() {
        return err_text(
            "ask_user has already been called in this turn. Stop calling tools and wait for the user's answer.",
        );
    }

    if ctx
        .events
        .send(TurnEvent::AskUser { question, options })
        .await
        .is_err()
    {
        return err_text("The turn ended before the question could be sent.");
    }

    ok_text(
        "Question sent to the user. Stop calling tools immediately and end your response so the user can answer.",
    )
}
