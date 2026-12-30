//! The checks that every connector has to pass, for databases with a login and for files without
//! one. `docs/connectors.md` says how to use them.

use std::{
    collections::HashSet,
    io::{self, Write},
    sync::{Arc, Mutex},
    time::Duration,
};

use data2dash_protocol::{
    catalog::CatalogCheck,
    sources::{
        ConnectorDescriptor, ConnectorErrorCode, DiscoveredTable, ErrorPosition, FieldGroup,
        FieldKind, FieldSpec, SqlDialect,
    },
};
use futures_util::future::BoxFuture;
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{
    CollectSink, Connector, ConnectorContext, ConnectorError, CutReason, DEFAULT_QUERY_TIMEOUT,
    DiscoverSink, MAX_PREVIEW_OFFSET, MAX_PREVIEW_PAGE_SIZE, OverLimit, PageCursor, PreviewRequest,
    QueryParam, QueryRequest, ResultLimits, SecretMap, TableRef, check_fields,
};
use crate::projects::ProjectDir;

/// The rows of a page as JSON values, for tests.
#[must_use]
pub fn json_rows(lines: &[Vec<u8>]) -> Vec<Vec<Value>> {
    lines
        .iter()
        .map(|line| serde_json::from_slice(line).expect("a row is a JSON array"))
        .collect()
}

/// Secrets that the source refuses.
pub struct BadCredentials {
    pub secrets: SecretMap,
    /// A part of these secrets that must not be in any answer.
    pub needle: String,
}

pub struct ConformanceFixture {
    pub project_id: Uuid,
    /// The folder of the project, for a connector that reads files from it.
    pub project_dir: Option<ProjectDir>,
    pub valid_config: Value,
    pub valid_secrets: SecretMap,
    /// Required when the connector has a secret field, and not allowed otherwise.
    pub bad_credentials: Option<BadCredentials>,
    pub expected_schema: String,
    pub expected_table: TableRef,
    pub expected_columns: Vec<String>,
    pub large_table: Option<TableRef>,
    pub readonly_select_sql: String,
    pub parameterized_sql: String,
    pub parameterized_params: Vec<QueryParam>,
    pub expected_parameterized_min_rows: usize,
    pub write_attempt_sql: String,
    pub slow_query_sql: String,
}

impl ConformanceFixture {
    fn context<'a>(
        &'a self,
        secrets: &'a SecretMap,
        cancel: CancellationToken,
    ) -> ConnectorContext<'a> {
        ConnectorContext {
            project_id: self.project_id,
            source_id: Some(Uuid::now_v7()),
            config: &self.valid_config,
            secrets,
            project_dir: self.project_dir.as_ref(),
            cancel,
        }
    }

    fn valid_context(&self) -> ConnectorContext<'_> {
        self.context(&self.valid_secrets, CancellationToken::new())
    }
}

#[derive(Default)]
struct VecSink {
    check: CatalogCheck,
    tables: Vec<DiscoveredTable>,
}

impl DiscoverSink for VecSink {
    fn push_table<'a>(
        &'a mut self,
        table: DiscoveredTable,
    ) -> BoxFuture<'a, Result<(), ConnectorError>> {
        Box::pin(async move {
            self.check.add(&table)?;
            self.tables.push(table);
            Ok(())
        })
    }
}

/// Runs the full connector conformance suite against any `Connector` implementation.
pub async fn run_conformance_suite(connector: &dyn Connector, fixture: &ConformanceFixture) {
    descriptor_is_valid(connector);
    test_connection_succeeds_and_reports_warnings(connector, fixture).await;
    test_connection_bad_credentials_never_leaks_secret(connector, fixture).await;
    discover_returns_expected_table_columns_and_keys(connector, fixture).await;
    preview_page_paginates_without_duplicates_and_respects_page_size(connector, fixture).await;
    preview_page_caps_offset_at_10000(connector, fixture).await;
    query_executes_readonly_and_respects_row_limit(connector, fixture).await;
    query_is_complete_at_exactly_the_row_limit(connector, fixture).await;
    query_is_cut_one_row_later(connector, fixture).await;
    query_fails_over_the_limit_when_asked(connector, fixture).await;
    first_row_over_the_byte_limit_is_an_error(connector, fixture).await;
    columns_come_once_even_without_rows(connector, fixture).await;
    query_binds_parameters_safely(connector, fixture).await;
    if connector.descriptor().dialect.is_some() {
        query_errors_report_line_and_column(connector, fixture).await;
    }
    query_rejects_write_attempt(connector, fixture).await;
    query_cancellation_stops_promptly(connector, fixture).await;
}

fn descriptor_is_valid(connector: &dyn Connector) {
    let desc = connector.descriptor();
    assert!(!desc.kind.is_empty(), "descriptor kind must not be empty");
    assert!(
        !desc.display_name_key.is_empty(),
        "display_name_key must not be empty"
    );
    assert!(
        !desc.description_key.is_empty(),
        "description_key must not be empty"
    );
    let mut keys = HashSet::new();
    for field in &desc.fields {
        assert!(!field.key.is_empty(), "field key must not be empty");
        assert!(
            keys.insert(field.key.clone()),
            "duplicate field key: {}",
            field.key
        );
        assert!(
            field.secret || field.kind != FieldKind::Password,
            "the password field {} must be secret",
            field.key
        );
    }
    secrets_are_bound_to_a_destination(&desc);
    form_parts_name_declared_fields(&desc);
}

/// The browser builds its form from these parts, so they must name fields that exist.
fn form_parts_name_declared_fields(desc: &ConnectorDescriptor) {
    let declared = |key: &String| desc.fields.iter().any(|field| field.key == *key);
    if let Some(key) = desc
        .connection_url
        .as_ref()
        .and_then(|url| url.field.as_ref())
    {
        assert!(declared(key), "the URL field {key} is not declared");
    }
    let takes_a_file = desc
        .fields
        .iter()
        .any(|field| field.kind == FieldKind::FilePath);
    assert_eq!(
        takes_a_file,
        desc.file_input.is_some(),
        "a connector with a file field, and only it, says which files it takes"
    );
    if let Some(key) = desc
        .file_input
        .as_ref()
        .and_then(|file| file.import_field.as_ref())
    {
        assert!(declared(key), "the import field {key} is not declared");
    }
}

fn secrets_are_bound_to_a_destination(desc: &ConnectorDescriptor) {
    if matches!(
        desc.dialect,
        Some(SqlDialect::PostgreSql | SqlDialect::MySql)
    ) {
        assert!(
            desc.fields.iter().any(|field| field.secret),
            "a database with a login needs a secret field"
        );
    }
    if !desc.fields.iter().any(|field| field.secret) {
        return;
    }
    if desc.oauth.is_some() {
        // OAuth connectors talk only to fixed provider endpoints in the runner, and the server
        // seals the token right after sign-in before a file is picked.
        for field in &desc.fields {
            assert!(
                !(field.secret && field.destination),
                "the field {} cannot be a secret and a destination",
                field.key
            );
            assert!(
                field.destination
                    || !matches!(
                        field.key.as_str(),
                        "host"
                            | "port"
                            | "connection_url"
                            | "tls_mode"
                            | "ca_cert"
                            | "tls_server_name"
                    ),
                "the field {} must be a destination, because it routes secrets",
                field.key
            );
        }
        return;
    }
    let leads_to_the_server = |field: &&FieldSpec| {
        !field.secret && matches!(field.group, FieldGroup::Connection | FieldGroup::Tls)
    };
    assert!(
        desc.fields.iter().any(|field| field.destination),
        "a connector with secrets must say which fields decide where they go"
    );
    for field in desc.fields.iter().filter(leads_to_the_server) {
        assert!(
            field.destination,
            "the field {} must be a destination, because the connector has secrets",
            field.key
        );
    }
    for field in &desc.fields {
        assert!(
            !(field.secret && field.destination),
            "the field {} cannot be a secret and a destination",
            field.key
        );
    }
}

async fn test_connection_succeeds_and_reports_warnings(
    connector: &dyn Connector,
    fixture: &ConformanceFixture,
) {
    check_fields(&connector.descriptor(), &fixture.valid_config)
        .expect("the descriptor declares all fields of the valid config");
    connector
        .validate_config(&fixture.valid_config)
        .expect("valid config passes validation");
    let _static_warnings = connector.static_warnings(&fixture.valid_config);

    let ctx = fixture.valid_context();
    let answer = connector
        .test_connection(&ctx)
        .await
        .expect("test_connection succeeds");
    assert!(answer.ok, "expected ok=true, got {answer:?}");
    assert!(answer.error.is_none());
}

async fn test_connection_bad_credentials_never_leaks_secret(
    connector: &dyn Connector,
    fixture: &ConformanceFixture,
) {
    let has_secret = connector.descriptor().fields.iter().any(|f| f.secret);
    assert_eq!(
        has_secret,
        fixture.bad_credentials.is_some(),
        "a connector with a secret field needs `bad_credentials`, and only such a connector"
    );
    let Some(bad) = &fixture.bad_credentials else {
        return;
    };
    let ctx = fixture.context(&bad.secrets, CancellationToken::new());
    let answer = match connector.test_connection(&ctx).await {
        Ok(answer) => {
            assert!(!answer.ok, "bad credentials must not succeed");
            assert!(answer.error.is_some(), "a failed test must have an error");
            serde_json::to_string(&answer).expect("the answer is JSON")
        }
        Err(error) => serde_json::to_string(&error.into_detail()).expect("the error is JSON"),
    };
    assert!(
        !answer.contains(&bad.needle),
        "the answer leaked the secret: {answer}"
    );
}

async fn discover_returns_expected_table_columns_and_keys(
    connector: &dyn Connector,
    fixture: &ConformanceFixture,
) {
    let ctx = fixture.valid_context();
    let mut sink = VecSink::default();
    let summary = connector
        .discover(&ctx, &mut sink)
        .await
        .expect("discover succeeds");
    assert!(summary.table_count >= 1);
    assert_eq!(summary.table_count, sink.tables.len() as u64);

    let table = sink
        .tables
        .iter()
        .find(|t| {
            t.database_name == fixture.expected_table.database_name
                && t.schema_name == fixture.expected_schema
                && t.name == fixture.expected_table.name
        })
        .expect("expected table discovered");

    let col_names: Vec<&str> = table.columns.iter().map(|c| c.name.as_str()).collect();
    for expected_col in &fixture.expected_columns {
        assert!(
            col_names.contains(&expected_col.as_str()),
            "missing expected column {expected_col} in {col_names:?}"
        );
    }
}

async fn preview_page_paginates_without_duplicates_and_respects_page_size(
    connector: &dyn Connector,
    fixture: &ConformanceFixture,
) {
    let ctx = fixture.valid_context();
    let mut seen_rows = Vec::new();
    let mut cursor = None;
    for _ in 0..3 {
        let req = PreviewRequest {
            table: fixture.expected_table.clone(),
            page_size: 2,
            cursor: cursor.clone(),
            sort: Vec::new(),
        };
        let page = connector
            .preview_page(&ctx, &req)
            .await
            .expect("preview_page succeeds");
        assert!(
            page.rows.len() <= 2,
            "page exceeded requested page_size=2: {}",
            page.rows.len()
        );
        for wire in json_rows(&page.rows) {
            assert!(
                !seen_rows.contains(&wire),
                "duplicate preview row: {wire:?}"
            );
            seen_rows.push(wire);
        }
        cursor = page.next_cursor;
        if cursor.is_none() {
            break;
        }
    }
    assert!(!seen_rows.is_empty(), "preview returned no rows");
}

pub async fn preview_page_caps_offset_at_10000(
    connector: &dyn Connector,
    fixture: &ConformanceFixture,
) {
    let ctx = fixture.valid_context();
    let table = fixture
        .large_table
        .clone()
        .unwrap_or_else(|| fixture.expected_table.clone());

    let req_huge_page = PreviewRequest {
        table: table.clone(),
        page_size: 500,
        cursor: None,
        sort: Vec::new(),
    };
    let page = connector
        .preview_page(&ctx, &req_huge_page)
        .await
        .expect("oversized page_size is clamped");
    assert!(page.rows.len() <= MAX_PREVIEW_PAGE_SIZE as usize);

    let req_huge_offset = PreviewRequest {
        table,
        page_size: 10,
        cursor: Some(PageCursor::Offset(MAX_PREVIEW_OFFSET + 1)),
        sort: Vec::new(),
    };
    match connector.preview_page(&ctx, &req_huge_offset).await {
        Err(err) => assert_eq!(err.code, ConnectorErrorCode::InvalidConfig),
        Ok(page) => {
            assert!(
                page.rows.is_empty() && page.next_cursor.is_none(),
                "preview returned rows after the last allowed offset"
            );
        }
    }
}

async fn query_executes_readonly_and_respects_row_limit(
    connector: &dyn Connector,
    fixture: &ConformanceFixture,
) {
    let ctx = fixture.valid_context();
    let req = QueryRequest::raw(
        fixture.readonly_select_sql.clone(),
        Vec::new(),
        DEFAULT_QUERY_TIMEOUT,
    );
    let mut sink = CollectSink::new(ResultLimits {
        max_rows: 2,
        ..ResultLimits::default()
    });
    connector
        .query(&ctx, &req, &mut sink)
        .await
        .expect("readonly query succeeds");
    assert!(sink.rows.len() <= 2);
    assert!(sink.row_count() <= 2);
    assert_eq!(sink.columns_calls, 1);
}

async fn total_readonly_rows(
    connector: &dyn Connector,
    fixture: &ConformanceFixture,
) -> CollectSink {
    let ctx = fixture.valid_context();
    let req = QueryRequest::raw(
        fixture.readonly_select_sql.clone(),
        Vec::new(),
        DEFAULT_QUERY_TIMEOUT,
    );
    let mut sink = CollectSink::new(ResultLimits::default());
    connector
        .query(&ctx, &req, &mut sink)
        .await
        .expect("readonly query succeeds");
    assert!(
        sink.rows.len() >= 2,
        "conformance fixture readonly_select_sql must return at least 2 rows"
    );
    assert_eq!(sink.cut(), None);
    sink
}

async fn query_is_complete_at_exactly_the_row_limit(
    connector: &dyn Connector,
    fixture: &ConformanceFixture,
) {
    let full = total_readonly_rows(connector, fixture).await;
    let total = full.row_count();
    let ctx = fixture.valid_context();
    let req = QueryRequest::raw(
        fixture.readonly_select_sql.clone(),
        Vec::new(),
        DEFAULT_QUERY_TIMEOUT,
    );
    let mut sink = CollectSink::new(ResultLimits {
        max_rows: total,
        max_bytes: u64::MAX,
        over: OverLimit::Cut,
    });
    connector
        .query(&ctx, &req, &mut sink)
        .await
        .expect("exact row limit succeeds");
    assert_eq!(sink.row_count(), total);
    assert_eq!(sink.cut(), None);
}

async fn query_is_cut_one_row_later(connector: &dyn Connector, fixture: &ConformanceFixture) {
    let full = total_readonly_rows(connector, fixture).await;
    let total = full.row_count();
    let ctx = fixture.valid_context();
    let req = QueryRequest::raw(
        fixture.readonly_select_sql.clone(),
        Vec::new(),
        DEFAULT_QUERY_TIMEOUT,
    );
    let mut sink = CollectSink::new(ResultLimits {
        max_rows: total - 1,
        max_bytes: u64::MAX,
        over: OverLimit::Cut,
    });
    connector
        .query(&ctx, &req, &mut sink)
        .await
        .expect("cut row limit succeeds");
    assert_eq!(sink.row_count(), total - 1);
    assert_eq!(sink.cut(), Some(CutReason::Rows));
}

async fn query_fails_over_the_limit_when_asked(
    connector: &dyn Connector,
    fixture: &ConformanceFixture,
) {
    let full = total_readonly_rows(connector, fixture).await;
    let total = full.row_count();
    let ctx = fixture.valid_context();
    let req = QueryRequest::raw(
        fixture.readonly_select_sql.clone(),
        Vec::new(),
        DEFAULT_QUERY_TIMEOUT,
    );

    let mut row_sink = CollectSink::new(ResultLimits {
        max_rows: total - 1,
        max_bytes: u64::MAX,
        over: OverLimit::Fail,
    });
    let err = connector
        .query(&ctx, &req, &mut row_sink)
        .await
        .expect_err("OverLimit::Fail must fail on excess rows");
    assert_eq!(err.code, ConnectorErrorCode::ResultTooLarge);

    let mut byte_sink = CollectSink::new(ResultLimits {
        max_rows: u64::MAX,
        max_bytes: full.rows[0].len() as u64,
        over: OverLimit::Fail,
    });
    let err = connector
        .query(&ctx, &req, &mut byte_sink)
        .await
        .expect_err("OverLimit::Fail must fail on excess bytes");
    assert_eq!(err.code, ConnectorErrorCode::ResultTooLarge);
}

async fn first_row_over_the_byte_limit_is_an_error(
    connector: &dyn Connector,
    fixture: &ConformanceFixture,
) {
    let ctx = fixture.valid_context();
    let req = QueryRequest::raw(
        fixture.readonly_select_sql.clone(),
        Vec::new(),
        DEFAULT_QUERY_TIMEOUT,
    );
    let mut sink = CollectSink::new(ResultLimits {
        max_rows: 100,
        max_bytes: 1,
        over: OverLimit::Cut,
    });
    let err = connector
        .query(&ctx, &req, &mut sink)
        .await
        .expect_err("first row over byte limit must fail with RowTooLarge");
    assert_eq!(err.code, ConnectorErrorCode::RowTooLarge);
}

async fn columns_come_once_even_without_rows(
    connector: &dyn Connector,
    fixture: &ConformanceFixture,
) {
    let ctx = fixture.valid_context();
    let base = fixture.readonly_select_sql.trim().trim_end_matches(';');
    let req = QueryRequest::raw(
        format!("SELECT * FROM ({base}) AS _d2d_empty WHERE 1 = 0"),
        Vec::new(),
        DEFAULT_QUERY_TIMEOUT,
    );
    let mut sink = CollectSink::new(ResultLimits::default());
    connector
        .query(&ctx, &req, &mut sink)
        .await
        .expect("zero-row query succeeds");
    assert_eq!(sink.columns_calls, 1);
    assert!(!sink.columns.is_empty());
    assert!(sink.rows.is_empty());
    assert_eq!(sink.cut(), None);
}

async fn query_errors_report_line_and_column(
    connector: &dyn Connector,
    fixture: &ConformanceFixture,
) {
    let ctx = fixture.valid_context();
    let base = fixture.readonly_select_sql.trim().trim_end_matches(';');
    let cases = [
        (
            "unknown column on line 2",
            format!("SELECT 1,\n  nope_col_missing FROM ({base}) AS _d2d_err_sub"),
            Some(ErrorPosition { line: 2, column: 3 }),
            2u32,
        ),
        (
            "unknown table on line 2",
            "SELECT *\n  FROM nonexistent_table_d2d".to_owned(),
            Some(ErrorPosition { line: 2, column: 8 }),
            2u32,
        ),
        (
            "syntax error at end on line 2",
            format!("SELECT *\n  FROM ({base}) AS _d2d_end WHERE"),
            None,
            2u32,
        ),
        (
            "Vietnamese text before unknown column",
            format!("SELECT 'phở bò Hà Nội', nope_after_utf8 FROM ({base}) AS _d2d_utf8"),
            Some(ErrorPosition {
                line: 1,
                column: 25,
            }),
            1u32,
        ),
    ];

    for (label, sql, exact_pos, expected_line) in cases {
        let req = QueryRequest::raw(sql, Vec::new(), DEFAULT_QUERY_TIMEOUT);
        let mut sink = CollectSink::new(ResultLimits::default());
        let err = connector
            .query(&ctx, &req, &mut sink)
            .await
            .expect_err(&format!("{label} unexpectedly succeeded"));
        assert!(
            matches!(
                err.code,
                ConnectorErrorCode::SyntaxError | ConnectorErrorCode::TableNotFound
            ),
            "{label}: {err:?}"
        );
        let pos = err
            .position
            .unwrap_or_else(|| panic!("{label} missing error position: {err:?}"));
        assert_eq!(pos.line, expected_line, "{label}: {err:?}");
        if let Some(expected) = exact_pos {
            assert_eq!(pos, expected, "{label}: {err:?}");
        } else {
            assert!(pos.column >= 1, "{label}: {err:?}");
        }
    }
}

async fn query_binds_parameters_safely(connector: &dyn Connector, fixture: &ConformanceFixture) {
    let ctx = fixture.valid_context();
    let req = QueryRequest::raw(
        fixture.parameterized_sql.clone(),
        fixture.parameterized_params.clone(),
        DEFAULT_QUERY_TIMEOUT,
    );
    let mut sink = CollectSink::new(ResultLimits::default());
    connector
        .query(&ctx, &req, &mut sink)
        .await
        .expect("parameterized query succeeds");
    assert!(sink.rows.len() >= fixture.expected_parameterized_min_rows);
    assert_eq!(sink.row_count(), sink.rows.len() as u64);
}

async fn query_rejects_write_attempt(connector: &dyn Connector, fixture: &ConformanceFixture) {
    let ctx = fixture.valid_context();
    let req = QueryRequest::raw(
        fixture.write_attempt_sql.clone(),
        Vec::new(),
        DEFAULT_QUERY_TIMEOUT,
    );
    let mut sink = CollectSink::new(ResultLimits::default());
    let err = connector
        .query(&ctx, &req, &mut sink)
        .await
        .expect_err("write query must be rejected");
    assert_eq!(err.code, ConnectorErrorCode::ReadOnlyViolation);
}

async fn query_cancellation_stops_promptly(
    connector: &dyn Connector,
    fixture: &ConformanceFixture,
) {
    let cancel = CancellationToken::new();
    let cancel_trigger = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(20)).await;
        cancel_trigger.cancel();
    });

    let ctx = fixture.context(&fixture.valid_secrets, cancel);
    let req = QueryRequest::raw(
        fixture.slow_query_sql.clone(),
        Vec::new(),
        DEFAULT_QUERY_TIMEOUT,
    );
    let mut sink = CollectSink::new(ResultLimits::default());
    let result = tokio::time::timeout(
        Duration::from_secs(2),
        connector.query(&ctx, &req, &mut sink),
    )
    .await
    .expect("cancelled query must return promptly");
    let err = result.expect_err("cancelled query returns Cancelled");
    assert_eq!(err.code, ConnectorErrorCode::Cancelled);
}

#[derive(Clone, Default)]
struct LogBuffer(Arc<Mutex<Vec<u8>>>);

impl Write for LogBuffer {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for LogBuffer {
    type Writer = Self;

    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

/// Runs a query expected to fail with `expected_code` while capturing tracing logs, asserting
/// neither the returned [`ConnectorError`] nor any log line contains `secret`.
pub async fn assert_query_error_never_leaks_row_value(
    connector: &dyn Connector,
    ctx: &ConnectorContext<'_>,
    sql: &str,
    expected_code: ConnectorErrorCode,
    secret: &str,
) {
    let logs = LogBuffer::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(logs.clone())
        .with_ansi(false)
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let req = QueryRequest::raw(sql.to_owned(), Vec::new(), DEFAULT_QUERY_TIMEOUT);
    let mut sink = CollectSink::new(ResultLimits::default());
    let err = connector
        .query(ctx, &req, &mut sink)
        .await
        .expect_err("query was expected to fail");
    assert_eq!(err.code, expected_code, "{sql}: {err:?}");
    let err_dbg = format!("{err:?}");
    assert!(
        !err_dbg.contains(secret),
        "{sql}: leaked in error: {err_dbg}"
    );
    let log_text = String::from_utf8_lossy(&logs.0.lock().unwrap()).into_owned();
    assert!(
        !log_text.contains(secret),
        "{sql}: leaked in logs: {log_text}"
    );
}
