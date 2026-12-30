use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
};

use data2dash_protocol::{
    oauth::RefreshOAuthTokenAnswer,
    sources::{ConnectorErrorCode, TableKind},
};
use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    sync::Mutex,
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{
    GoogleSheetsConnector,
    api::{GoogleApiClient, GoogleApiError, OAuthRefresher, RefreshError},
};
use crate::{
    connectors::{
        CollectSink, Connector, ConnectorContext, DiscoverSink, PreviewRequest, QueryParam,
        QueryRequest, ResultLimits, SecretMap, TableRef,
        conformance::{BadCredentials, ConformanceFixture, json_rows, run_conformance_suite},
        source_secrets::{SecretBinding, SourceSecrets},
    },
    files::Files,
    layout::DataLayout,
    projects::ProjectRegistry,
    secrets::SecretStore,
};

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        Self(std::env::temp_dir().join(format!("d2d-gsheets-test-{}", Uuid::now_v7())))
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[derive(Clone)]
struct MockSheetState {
    allowed_token: String,
    picked_id: String,
    modified_time: String,
    version: String,
    name: String,
    sheets: Vec<(String, Vec<Vec<Value>>)>,
    drive_calls: Arc<AtomicUsize>,
    values_calls: Arc<AtomicUsize>,
}

struct FakeGoogleServer {
    base_url: String,
    state: Arc<Mutex<MockSheetState>>,
}

impl FakeGoogleServer {
    async fn start(initial: MockSheetState) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = Arc::new(Mutex::new(initial));
        let server_state = Arc::clone(&state);

        tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let state = Arc::clone(&server_state);
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 16 * 1024];
                    let n = stream.read(&mut buf).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let first_line = req.lines().next().unwrap_or("");
                    let path_and_query = first_line.split_whitespace().nth(1).unwrap_or("/");
                    let (path, query) = path_and_query
                        .split_once('?')
                        .unwrap_or((path_and_query, ""));
                    let auth = req
                        .lines()
                        .find_map(|line| {
                            let (name, val) = line.split_once(':')?;
                            name.eq_ignore_ascii_case("authorization")
                                .then(|| val.trim().to_owned())
                        })
                        .unwrap_or_default();

                    let (status, body) = handle_mock_request(&state, path, query, &auth).await;
                    let response = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(response.as_bytes()).await;
                    let _ = stream.write_all(body.as_bytes()).await;
                });
            }
        });

        Self {
            base_url: format!("http://{addr}"),
            state,
        }
    }
}

async fn handle_mock_request(
    state: &Arc<Mutex<MockSheetState>>,
    path: &str,
    query: &str,
    auth: &str,
) -> (&'static str, String) {
    let guard = state.lock().await;
    let expected_auth = format!("Bearer {}", guard.allowed_token);
    if auth != expected_auth {
        return (
            "401 Unauthorized",
            json!({ "error": { "code": 401, "message": "Invalid Credentials" } }).to_string(),
        );
    }

    if let Some(file_id) = path.strip_prefix("/drive/v3/files/") {
        guard.drive_calls.fetch_add(1, Ordering::Relaxed);
        if file_id != guard.picked_id {
            return (
                "404 Not Found",
                json!({ "error": { "code": 404, "message": "File not found" } }).to_string(),
            );
        }
        return (
            "200 OK",
            json!({
                "id": guard.picked_id,
                "name": guard.name,
                "mimeType": "application/vnd.google-apps.spreadsheet",
                "modifiedTime": guard.modified_time,
                "version": guard.version,
            })
            .to_string(),
        );
    }

    if let Some(rest) = path.strip_prefix("/sheets/v4/spreadsheets/") {
        if let Some(sheet_id) = rest.strip_suffix("/values:batchGet") {
            guard.values_calls.fetch_add(1, Ordering::Relaxed);
            if sheet_id != guard.picked_id {
                return (
                    "404 Not Found",
                    json!({ "error": { "code": 404, "message": "Requested entity was not found" } })
                        .to_string(),
                );
            }
            let ranges: Vec<String> = query
                .split('&')
                .filter_map(|pair| pair.strip_prefix("ranges="))
                .map(percent_decode)
                .collect();
            let value_ranges: Vec<Value> = ranges
                .iter()
                .map(|range| {
                    let title = range.trim_matches('\'').replace("''", "'");
                    let rows = guard
                        .sheets
                        .iter()
                        .find(|(name, _)| *name == title)
                        .map(|(_, rows)| rows.clone())
                        .unwrap_or_default();
                    json!({ "range": range, "majorDimension": "ROWS", "values": rows })
                })
                .collect();
            return ("200 OK", json!({ "valueRanges": value_ranges }).to_string());
        }

        if rest == guard.picked_id {
            let sheets: Vec<Value> = guard
                .sheets
                .iter()
                .enumerate()
                .map(|(idx, (title, _))| {
                    json!({
                        "properties": {
                            "sheetId": idx + 1,
                            "title": title,
                            "sheetType": "GRID"
                        }
                    })
                })
                .collect();
            return (
                "200 OK",
                json!({
                    "properties": { "title": guard.name },
                    "sheets": sheets,
                })
                .to_string(),
            );
        }

        return (
            "404 Not Found",
            json!({ "error": { "code": 404, "message": "Spreadsheet not found" } }).to_string(),
        );
    }

    ("404 Not Found", "{}".to_owned())
}

fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
        } else if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3])
            && let Ok(byte) = u8::from_str_radix(hex, 16)
        {
            out.push(byte);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

struct MockRefresher {
    result: Mutex<Result<RefreshOAuthTokenAnswer, RefreshError>>,
    calls: AtomicUsize,
}

impl MockRefresher {
    fn ok(access_token: &str, refresh_token: Option<&str>, expires_in: Option<u64>) -> Self {
        Self {
            result: Mutex::new(Ok(RefreshOAuthTokenAnswer {
                access_token: access_token.to_owned(),
                refresh_token: refresh_token.map(str::to_owned),
                binding: None,
                expires_in,
            })),
            calls: AtomicUsize::new(0),
        }
    }

    fn revoked() -> Self {
        Self {
            result: Mutex::new(Err(RefreshError::Revoked)),
            calls: AtomicUsize::new(0),
        }
    }
}

impl OAuthRefresher for MockRefresher {
    fn refresh<'a>(
        &'a self,
        _source_id: Uuid,
        _provider: &'a str,
        _refresh_token: &'a str,
        _binding: &'a str,
    ) -> BoxFuture<'a, Result<RefreshOAuthTokenAnswer, RefreshError>> {
        Box::pin(async move {
            self.calls.fetch_add(1, Ordering::Relaxed);
            self.result.lock().await.clone()
        })
    }
}

fn default_mock_state() -> MockSheetState {
    MockSheetState {
        allowed_token: "access-valid".to_owned(),
        picked_id: "sheet_picked_123".to_owned(),
        modified_time: "2026-12-30T10:00:00Z".to_owned(),
        version: "1".to_owned(),
        name: "Sales Workbook".to_owned(),
        sheets: vec![
            (
                "Orders".to_owned(),
                vec![
                    vec![json!("id"), json!("customer"), json!("amount")],
                    vec![json!(1), json!("ok"), json!(12.5)],
                    vec![json!(2), json!("An"), json!(25.0)],
                    vec![json!(3), json!("Bình"), json!(37.5)],
                    vec![json!(4), json!("Chi"), json!(50.0)],
                ],
            ),
            (
                "Custom".to_owned(),
                vec![
                    vec![json!("Q4 Summary")],
                    vec![],
                    vec![json!("code"), json!("day"), json!("active")],
                    vec![json!("001"), json!("25/03/2026"), json!(true)],
                    vec![json!("002"), json!("26/03/2026"), json!(false)],
                    vec![],
                    vec![
                        json!("region"),
                        json!("qty"),
                        Value::Null,
                        json!("tag"),
                        json!("n"),
                    ],
                    vec![json!("North"), json!(10), Value::Null, json!("a"), json!(1)],
                    vec![json!("South"), json!(20), Value::Null, json!("b"), json!(2)],
                ],
            ),
        ],
        drive_calls: Arc::new(AtomicUsize::new(0)),
        values_calls: Arc::new(AtomicUsize::new(0)),
    }
}

fn token_secret(access: &str, refresh: Option<&str>, expires_at: Option<i64>) -> SecretMap {
    let payload = json!({
        "access_token": access,
        "refresh_token": refresh,
        "expires_at": expires_at,
    })
    .to_string();
    SecretMap::from_pairs([("oauth_token", payload.as_str())])
}

#[derive(Default)]
struct CollectTables(Vec<data2dash_protocol::sources::DiscoveredTable>);

impl DiscoverSink for CollectTables {
    fn push_table<'a>(
        &'a mut self,
        table: data2dash_protocol::sources::DiscoveredTable,
    ) -> BoxFuture<'a, Result<(), crate::connectors::ConnectorError>> {
        Box::pin(async move {
            self.0.push(table);
            Ok(())
        })
    }
}

#[tokio::test]
async fn google_sheets_passes_connector_conformance_suite() {
    let dir = TempDir::new();
    let layout = DataLayout::init(&dir.0, None).unwrap();
    let projects = Arc::new(ProjectRegistry::open(&layout, None).unwrap());
    let files = Files::for_tests(&layout, &projects);
    let server = FakeGoogleServer::start(default_mock_state()).await;
    let api = GoogleApiClient::for_test(
        format!("{}/drive/v3", server.base_url),
        format!("{}/sheets/v4", server.base_url),
    );
    let connector = GoogleSheetsConnector::for_test(
        files,
        None,
        Arc::new(MockRefresher::revoked()),
        api,
        Arc::new(|| 1_700_000_000),
    );

    let project_id = Uuid::now_v7();
    let project_dir = projects.ensure(project_id).unwrap();
    let fixture = ConformanceFixture {
        project_id,
        project_dir: Some(project_dir),
        valid_config: json!({
            "spreadsheet_id": "sheet_picked_123",
            "refresh_interval_minutes": 60,
        }),
        valid_secrets: token_secret("access-valid", Some("refresh-1"), Some(1_700_003_600)),
        bad_credentials: Some(BadCredentials {
            secrets: token_secret("bad-secret-needle-xyz", None, None),
            needle: "bad-secret-needle-xyz".to_owned(),
        }),
        expected_schema: String::new(),
        expected_table: TableRef {
            database_name: String::new(),
            schema_name: String::new(),
            name: "Orders".to_owned(),
        },
        expected_columns: vec!["id".to_owned(), "customer".to_owned(), "amount".to_owned()],
        large_table: None,
        readonly_select_sql: "SELECT id, customer, amount FROM \"Orders\"".to_owned(),
        parameterized_sql: "SELECT id FROM \"Orders\" WHERE customer = $1".to_owned(),
        parameterized_params: vec![QueryParam::Text("ok".to_owned())],
        expected_parameterized_min_rows: 1,
        write_attempt_sql: "DELETE FROM \"Orders\"".to_owned(),
        slow_query_sql: "WITH RECURSIVE r(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM r WHERE n < 50000000) SELECT count(*) FROM r".to_owned(),
    };

    run_conformance_suite(&connector, &fixture).await;
}

#[tokio::test]
async fn unpicked_file_is_refused_and_custom_layout_is_detected() {
    let dir = TempDir::new();
    let layout = DataLayout::init(&dir.0, None).unwrap();
    let projects = Arc::new(ProjectRegistry::open(&layout, None).unwrap());
    let files = Files::for_tests(&layout, &projects);
    let server = FakeGoogleServer::start(default_mock_state()).await;
    let api = GoogleApiClient::for_test(
        format!("{}/drive/v3", server.base_url),
        format!("{}/sheets/v4", server.base_url),
    );
    let connector = GoogleSheetsConnector::for_test(
        files,
        None,
        Arc::new(MockRefresher::revoked()),
        api,
        Arc::new(|| 1_700_000_000),
    );

    let project_id = Uuid::now_v7();
    let project_dir = projects.ensure(project_id).unwrap();
    let secrets = token_secret("access-valid", Some("refresh-1"), Some(1_700_003_600));

    // Request for an unpicked file must be refused.
    let other_config = json!({ "spreadsheet_id": "unpicked_other_sheet_999" });
    let ctx_other = ConnectorContext {
        project_id,
        source_id: Some(Uuid::now_v7()),
        config: &other_config,
        secrets: &secrets,
        project_dir: Some(&project_dir),
        cancel: CancellationToken::new(),
    };
    let err = connector.test_connection(&ctx_other).await.unwrap_err();
    assert_eq!(err.code, ConnectorErrorCode::PermissionDenied);

    // Picked file discovers both standard and custom layout tables.
    let valid_config = json!({ "spreadsheet_id": "sheet_picked_123" });
    let ctx_valid = ConnectorContext {
        project_id,
        source_id: Some(Uuid::now_v7()),
        config: &valid_config,
        secrets: &secrets,
        project_dir: Some(&project_dir),
        cancel: CancellationToken::new(),
    };
    let mut sink = CollectTables::default();
    let summary = connector.discover(&ctx_valid, &mut sink).await.unwrap();
    assert_eq!(summary.table_count, 4);
    assert_eq!(sink.0[0].kind, TableKind::Sheet);
    let names: Vec<&str> = sink.0.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, ["Orders", "Custom", "Custom (2)", "Custom (3)"]);

    // Leading zeros preserved in custom layout table!
    let preview = connector
        .preview_page(
            &ctx_valid,
            &PreviewRequest {
                table: TableRef {
                    database_name: String::new(),
                    schema_name: String::new(),
                    name: "Custom".to_owned(),
                },
                page_size: 10,
                cursor: None,
                sort: Vec::new(),
            },
        )
        .await
        .unwrap();
    let rows = json_rows(&preview.rows);
    assert_eq!(rows[0][0], json!("001"));
    assert_eq!(rows[0][1], json!("2026-03-25"));
    assert_eq!(rows[0][2], json!(true));
}

#[tokio::test]
async fn stale_data_rereads_only_when_interval_passed_and_sheet_changed() {
    let dir = TempDir::new();
    let layout = DataLayout::init(&dir.0, None).unwrap();
    let projects = Arc::new(ProjectRegistry::open(&layout, None).unwrap());
    let files = Files::for_tests(&layout, &projects);
    let mock = default_mock_state();
    let drive_calls = Arc::clone(&mock.drive_calls);
    let values_calls = Arc::clone(&mock.values_calls);
    let server = FakeGoogleServer::start(mock).await;
    let api = GoogleApiClient::for_test(
        format!("{}/drive/v3", server.base_url),
        format!("{}/sheets/v4", server.base_url),
    );
    let clock = Arc::new(AtomicU64::new(1_700_000_000));
    let clock_fn = {
        let clock = Arc::clone(&clock);
        Arc::new(move || clock.load(Ordering::Relaxed))
    };
    let connector = GoogleSheetsConnector::for_test(
        files,
        None,
        Arc::new(MockRefresher::revoked()),
        api,
        clock_fn,
    );

    let project_id = Uuid::now_v7();
    let source_id = Uuid::now_v7();
    let project_dir = projects.ensure(project_id).unwrap();
    let config = json!({
        "spreadsheet_id": "sheet_picked_123",
        "refresh_interval_minutes": 5,
    });
    let secrets = token_secret("access-valid", Some("refresh-1"), Some(1_800_000_000));
    let ctx = ConnectorContext {
        project_id,
        source_id: Some(source_id),
        config: &config,
        secrets: &secrets,
        project_dir: Some(&project_dir),
        cancel: CancellationToken::new(),
    };

    // Initial discover syncs once.
    let mut sink = CollectTables::default();
    connector.discover(&ctx, &mut sink).await.unwrap();
    assert_eq!(drive_calls.load(Ordering::Relaxed), 1);
    assert_eq!(values_calls.load(Ordering::Relaxed), 1);

    // Within 5 minutes (120s later): neither Drive nor Sheets API is called.
    clock.store(1_700_000_120, Ordering::Relaxed);
    let mut q_sink = CollectSink::new(ResultLimits::default());
    connector
        .query(
            &ctx,
            &QueryRequest::raw(
                "SELECT count(*) FROM \"Orders\"",
                Vec::new(),
                std::time::Duration::from_secs(10),
            ),
            &mut q_sink,
        )
        .await
        .unwrap();
    assert_eq!(json_rows(&q_sink.rows)[0][0], json!("4"));
    assert_eq!(drive_calls.load(Ordering::Relaxed), 1);
    assert_eq!(values_calls.load(Ordering::Relaxed), 1);

    // Past 5 minutes (400s total), but sheet has NOT changed: Drive is checked, Sheets values NOT downloaded.
    clock.store(1_700_000_400, Ordering::Relaxed);
    let mut q_sink2 = CollectSink::new(ResultLimits::default());
    connector
        .query(
            &ctx,
            &QueryRequest::raw(
                "SELECT count(*) FROM \"Orders\"",
                Vec::new(),
                std::time::Duration::from_secs(10),
            ),
            &mut q_sink2,
        )
        .await
        .unwrap();
    assert_eq!(drive_calls.load(Ordering::Relaxed), 2);
    assert_eq!(values_calls.load(Ordering::Relaxed), 1);

    // Past another 5 minutes (800s total), AND sheet changed on Drive: values are re-downloaded & query sees the new row!
    {
        let mut st = server.state.lock().await;
        st.modified_time = "2026-12-30T10:15:00Z".to_owned();
        st.version = "2".to_owned();
        st.sheets[0]
            .1
            .push(vec![json!(5), json!("Dũng"), json!(62.5)]);
    }
    clock.store(1_700_000_800, Ordering::Relaxed);
    let mut q_sink3 = CollectSink::new(ResultLimits::default());
    connector
        .query(
            &ctx,
            &QueryRequest::raw(
                "SELECT count(*) FROM \"Orders\"",
                Vec::new(),
                std::time::Duration::from_secs(10),
            ),
            &mut q_sink3,
        )
        .await
        .unwrap();
    assert_eq!(json_rows(&q_sink3.rows)[0][0], json!("5"));
    assert_eq!(drive_calls.load(Ordering::Relaxed), 3);
    assert_eq!(values_calls.load(Ordering::Relaxed), 2);
}

#[tokio::test]
async fn expired_token_refreshes_and_persists_while_revoked_requests_reconnect() {
    let dir = TempDir::new();
    let layout = DataLayout::init(&dir.0, None).unwrap();
    let projects = Arc::new(ProjectRegistry::open(&layout, None).unwrap());
    let files = Files::for_tests(&layout, &projects);
    let store = Arc::new(SecretStore::open(&layout.secrets_dir()).unwrap());
    let source_secrets = Arc::new(SourceSecrets::new(store));

    let mut mock = default_mock_state();
    mock.allowed_token = "access-refreshed".to_owned();
    let server = FakeGoogleServer::start(mock).await;
    let api = GoogleApiClient::for_test(
        format!("{}/drive/v3", server.base_url),
        format!("{}/sheets/v4", server.base_url),
    );
    let refresher = Arc::new(MockRefresher::ok(
        "access-refreshed",
        Some("refresh-rotated"),
        Some(3600),
    ));
    let connector = GoogleSheetsConnector::for_test(
        Arc::clone(&files),
        Some(Arc::clone(&source_secrets)),
        refresher.clone(),
        api.clone(),
        Arc::new(|| 1_700_000_000),
    );

    let project_id = Uuid::now_v7();
    let source_id = Uuid::now_v7();
    let project_dir = projects.ensure(project_id).unwrap();
    let config = json!({ "spreadsheet_id": "sheet_picked_123" });
    let binding = SecretBinding::new(project_id, &connector.descriptor(), &config);
    let initial_secrets = token_secret("access-expired", Some("refresh-1"), Some(1_699_999_000));
    source_secrets
        .put(source_id, &binding, &initial_secrets)
        .unwrap();

    let ctx = ConnectorContext {
        project_id,
        source_id: Some(source_id),
        config: &config,
        secrets: &initial_secrets,
        project_dir: Some(&project_dir),
        cancel: CancellationToken::new(),
    };
    let answer = connector.test_connection(&ctx).await.unwrap();
    assert!(answer.ok);
    assert_eq!(refresher.calls.load(Ordering::Relaxed), 1);

    // Persisted rotated token is in SourceSecrets.
    let loaded = source_secrets.load(source_id, &binding).unwrap();
    let raw = loaded.get("oauth_token").unwrap();
    assert!(raw.contains("access-refreshed"));
    assert!(raw.contains("refresh-rotated"));

    // Revoked refresh token surfaces AuthenticationFailed with reconnect hint.
    let revoked_connector = GoogleSheetsConnector::for_test(
        files,
        Some(source_secrets),
        Arc::new(MockRefresher::revoked()),
        api,
        Arc::new(|| 1_700_000_000),
    );
    let err = revoked_connector.test_connection(&ctx).await.unwrap_err();
    assert_eq!(err.code, ConnectorErrorCode::AuthenticationFailed);
    assert_eq!(
        err.hint_key.as_deref(),
        Some("connectors.google_sheets.errors.reconnect_required")
    );
}

#[tokio::test]
async fn download_workbook_enforces_cumulative_byte_budget_and_empty_cell_slots() {
    let payload = "x".repeat(60);
    let ten_sheets: Vec<(String, Vec<Vec<Value>>)> = (0..10)
        .map(|i| {
            (
                format!("Sheet{i}"),
                vec![
                    vec![json!("col"), json!("val")],
                    vec![json!(i), json!(payload)],
                ],
            )
        })
        .collect();
    let single_batch_server = FakeGoogleServer::start({
        let mut mock = default_mock_state();
        mock.sheets = ten_sheets.clone();
        mock
    })
    .await;
    let single_batch_api = GoogleApiClient::for_test(
        format!("{}/drive/v3", single_batch_server.base_url),
        format!("{}/sheets/v4", single_batch_server.base_url),
    );
    let cancel = CancellationToken::new();

    // 10 sheets fit in batch 1 (< 1,500 bytes), while 12 sheets span batch 1 + batch 2
    // and must fail with TooLarge once their cumulative total exceeds 1,500 bytes.
    single_batch_api
        .download_workbook_with_limits("access-valid", "sheet_picked_123", 1_500, 100_000, &cancel)
        .await
        .expect("single batch within cumulative budget");

    let mut twelve_sheets = ten_sheets;
    for i in 10..12 {
        twelve_sheets.push((
            format!("Sheet{i}"),
            vec![
                vec![json!("col"), json!("val")],
                vec![json!(i), json!(payload)],
            ],
        ));
    }
    let multi_batch_server = FakeGoogleServer::start({
        let mut mock = default_mock_state();
        mock.sheets = twelve_sheets;
        mock
    })
    .await;
    let multi_batch_api = GoogleApiClient::for_test(
        format!("{}/drive/v3", multi_batch_server.base_url),
        format!("{}/sheets/v4", multi_batch_server.base_url),
    );
    let err = multi_batch_api
        .download_workbook_with_limits("access-valid", "sheet_picked_123", 1_500, 100_000, &cancel)
        .await
        .unwrap_err();
    assert_eq!(err, GoogleApiError::TooLarge);

    // Sparse rows full of empty strings still count against the cell-slot budget.
    let mut sparse_mock = default_mock_state();
    sparse_mock.sheets = vec![(
        "Sparse".to_owned(),
        vec![vec![Value::String(String::new()); 50]; 10],
    )];
    let sparse_server = FakeGoogleServer::start(sparse_mock).await;
    let sparse_api = GoogleApiClient::for_test(
        format!("{}/drive/v3", sparse_server.base_url),
        format!("{}/sheets/v4", sparse_server.base_url),
    );
    let err = sparse_api
        .download_workbook_with_limits("access-valid", "sheet_picked_123", 1_000_000, 100, &cancel)
        .await
        .unwrap_err();
    assert_eq!(err, GoogleApiError::TooManyRows);
}
