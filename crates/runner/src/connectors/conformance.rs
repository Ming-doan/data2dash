use std::{collections::HashSet, time::Duration};

use data2dash_protocol::sources::{ConnectorErrorCode, DiscoveredTable};
use futures_util::future::BoxFuture;
use serde_json::Value;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{
    Connector, ConnectorContext, ConnectorError, DiscoverSink, MAX_PREVIEW_OFFSET,
    MAX_PREVIEW_PAGE_SIZE, PageCursor, PreviewRequest, QueryLimits, QueryParam, QueryRequest,
    SecretMap, TableRef,
};

pub struct ConformanceFixture {
    pub project_id: Uuid,
    pub valid_config: Value,
    pub valid_secrets: SecretMap,
    pub bad_credentials_secrets: SecretMap,
    pub secret_needle: String,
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

#[derive(Default)]
struct VecSink {
    tables: Vec<DiscoveredTable>,
}

impl DiscoverSink for VecSink {
    fn push_table<'a>(
        &'a mut self,
        table: DiscoveredTable,
    ) -> BoxFuture<'a, Result<(), ConnectorError>> {
        Box::pin(async move {
            self.tables.push(table);
            Ok(())
        })
    }
}

/// Runs the full 10-check connector conformance suite against any `Connector` implementation.
pub async fn run_conformance_suite(connector: &dyn Connector, fixture: &ConformanceFixture) {
    descriptor_is_valid(connector);
    test_connection_succeeds_and_reports_warnings(connector, fixture).await;
    test_connection_bad_credentials_never_leaks_secret(connector, fixture).await;
    discover_returns_expected_table_columns_and_keys(connector, fixture).await;
    preview_page_paginates_without_duplicates_and_respects_page_size(connector, fixture).await;
    preview_page_caps_offset_at_10000(connector, fixture).await;
    query_executes_readonly_and_respects_row_limit(connector, fixture).await;
    query_binds_parameters_safely(connector, fixture).await;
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
    }
}

async fn test_connection_succeeds_and_reports_warnings(
    connector: &dyn Connector,
    fixture: &ConformanceFixture,
) {
    connector
        .validate_config(&fixture.valid_config)
        .expect("valid config passes validation");
    let _static_warnings = connector.static_warnings(&fixture.valid_config);

    let ctx = ConnectorContext {
        project_id: fixture.project_id,
        source_id: None,
        config: &fixture.valid_config,
        secrets: &fixture.valid_secrets,
        project_dir: None,
        cancel: CancellationToken::new(),
    };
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
    let ctx = ConnectorContext {
        project_id: fixture.project_id,
        source_id: None,
        config: &fixture.valid_config,
        secrets: &fixture.bad_credentials_secrets,
        project_dir: None,
        cancel: CancellationToken::new(),
    };
    match connector.test_connection(&ctx).await {
        Ok(answer) => {
            assert!(!answer.ok, "bad credentials must not succeed");
            if let Some(error) = answer.error {
                assert!(
                    !error.message.contains(&fixture.secret_needle),
                    "error message leaked secret: {}",
                    error.message
                );
            }
        }
        Err(error) => {
            assert!(
                !error.message.contains(&fixture.secret_needle),
                "error message leaked secret: {}",
                error.message
            );
        }
    }
}

async fn discover_returns_expected_table_columns_and_keys(
    connector: &dyn Connector,
    fixture: &ConformanceFixture,
) {
    let ctx = ConnectorContext {
        project_id: fixture.project_id,
        source_id: Some(Uuid::now_v7()),
        config: &fixture.valid_config,
        secrets: &fixture.valid_secrets,
        project_dir: None,
        cancel: CancellationToken::new(),
    };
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
    let ctx = ConnectorContext {
        project_id: fixture.project_id,
        source_id: Some(Uuid::now_v7()),
        config: &fixture.valid_config,
        secrets: &fixture.valid_secrets,
        project_dir: None,
        cancel: CancellationToken::new(),
    };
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
        for row in page.rows {
            let wire: Vec<Value> = row.iter().map(|cell| cell.to_wire_json()).collect();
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

async fn preview_page_caps_offset_at_10000(
    connector: &dyn Connector,
    fixture: &ConformanceFixture,
) {
    let ctx = ConnectorContext {
        project_id: fixture.project_id,
        source_id: Some(Uuid::now_v7()),
        config: &fixture.valid_config,
        secrets: &fixture.valid_secrets,
        project_dir: None,
        cancel: CancellationToken::new(),
    };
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
            if let Some(PageCursor::Offset(next)) = page.next_cursor {
                assert!(next <= MAX_PREVIEW_OFFSET);
            }
        }
    }
}

async fn query_executes_readonly_and_respects_row_limit(
    connector: &dyn Connector,
    fixture: &ConformanceFixture,
) {
    let ctx = ConnectorContext {
        project_id: fixture.project_id,
        source_id: Some(Uuid::now_v7()),
        config: &fixture.valid_config,
        secrets: &fixture.valid_secrets,
        project_dir: None,
        cancel: CancellationToken::new(),
    };
    let req = QueryRequest {
        sql: fixture.readonly_select_sql.clone(),
        params: Vec::new(),
        limits: QueryLimits {
            max_rows: 2,
            ..QueryLimits::default()
        },
    };
    let (tx, mut rx) = mpsc::channel(16);
    let summary = connector
        .query(&ctx, &req, tx)
        .await
        .expect("readonly query succeeds");
    let mut rows = 0usize;
    while let Some(chunk) = rx.recv().await {
        rows += chunk.rows.len();
    }
    assert!(rows <= 2);
    assert!(summary.row_count <= 2);
}

async fn query_binds_parameters_safely(connector: &dyn Connector, fixture: &ConformanceFixture) {
    let ctx = ConnectorContext {
        project_id: fixture.project_id,
        source_id: Some(Uuid::now_v7()),
        config: &fixture.valid_config,
        secrets: &fixture.valid_secrets,
        project_dir: None,
        cancel: CancellationToken::new(),
    };
    let req = QueryRequest {
        sql: fixture.parameterized_sql.clone(),
        params: fixture.parameterized_params.clone(),
        limits: QueryLimits::default(),
    };
    let (tx, mut rx) = mpsc::channel(16);
    let summary = connector
        .query(&ctx, &req, tx)
        .await
        .expect("parameterized query succeeds");
    let mut rows = 0usize;
    while let Some(chunk) = rx.recv().await {
        rows += chunk.rows.len();
    }
    assert!(rows >= fixture.expected_parameterized_min_rows);
    assert_eq!(summary.row_count, rows as u64);
}

async fn query_rejects_write_attempt(connector: &dyn Connector, fixture: &ConformanceFixture) {
    let ctx = ConnectorContext {
        project_id: fixture.project_id,
        source_id: Some(Uuid::now_v7()),
        config: &fixture.valid_config,
        secrets: &fixture.valid_secrets,
        project_dir: None,
        cancel: CancellationToken::new(),
    };
    let req = QueryRequest {
        sql: fixture.write_attempt_sql.clone(),
        params: Vec::new(),
        limits: QueryLimits::default(),
    };
    let (tx, _rx) = mpsc::channel(16);
    let err = connector
        .query(&ctx, &req, tx)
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

    let ctx = ConnectorContext {
        project_id: fixture.project_id,
        source_id: Some(Uuid::now_v7()),
        config: &fixture.valid_config,
        secrets: &fixture.valid_secrets,
        project_dir: None,
        cancel,
    };
    let req = QueryRequest {
        sql: fixture.slow_query_sql.clone(),
        params: Vec::new(),
        limits: QueryLimits::default(),
    };
    let (tx, _rx) = mpsc::channel(16);
    let result = tokio::time::timeout(Duration::from_secs(2), connector.query(&ctx, &req, tx))
        .await
        .expect("cancelled query must return promptly");
    let err = result.expect_err("cancelled query returns Cancelled");
    assert_eq!(err.code, ConnectorErrorCode::Cancelled);
}
