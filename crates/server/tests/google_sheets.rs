//! Google Sheets source end-to-end integration tests: optional config, OAuth PKCE & sealing
//! without DB/log token storage, `drive.file` access checks, token renewal over `/ws/runner`,
//! reconnect after revocation, refresh interval re-reads, and per-route CSP.

mod runner_support;
mod support;

use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use axum::{
    Form, Json, Router,
    body::Body,
    extract::{Path, Query, State},
    http::{HeaderMap, Method, Request, StatusCode, header},
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
};
use data2dash_protocol::{CallError, Peer, identity::PublicKeys, oauth::RefreshOAuthToken};
use data2dash_runner::{
    agents::{Agents, Chats, TurnLimits},
    client::{Client, Status},
    connect::{Network, ProxySettings, ServerAddress, Trust},
    connectors::{
        ConnectorRegistry,
        google_sheets::{
            GoogleSheetsConnector,
            api::{GoogleApiClient, PeerOAuthRefresher},
        },
        source_secrets::SourceSecrets,
    },
    credentials::StoredCredentials,
    features::{self, FeatureContext},
    files::Files,
    identity::IdentityFiles,
    layout::DataLayout,
    projects::ProjectRegistry,
    secrets::SecretStore,
};
use data2dash_server::{app, features::sources::compute_refresh_binding, state::AppState};
use oauth2::{PkceCodeChallenge, PkceCodeVerifier};
use runner_support::{
    FAST, PATIENCE, TestServer,
    browser::{self, next_event},
    serve,
};
use rustls::RootCertStore;
use serde_json::{Value, json};
use sqlx::{PgPool, Row};
use tokio::{
    net::TcpListener,
    sync::{Mutex, watch},
    time::timeout,
};
use tokio_util::sync::{CancellationToken, DropGuard};
use tracing_subscriber::layer::SubscriberExt;
use url::Url;
use uuid::Uuid;

use support::folder::TestFolder;

const CLIENT_ID: &str = "123456789012-fake.apps.googleusercontent.com";
const CLIENT_SECRET: &str = "fake-google-client-secret";
const PICKER_KEY: &str = "fake-google-picker-key";

#[derive(Clone, Default)]
struct FakeGoogleState {
    codes: HashMap<String, (String, String)>,
    valid_access_token: String,
    valid_refresh_token: String,
    revoked: bool,
    picked_id: String,
    modified_time: String,
    version: String,
    rows: Vec<Vec<Value>>,
    secrets_seen: Vec<String>,
    refresh_calls: usize,
    values_calls: usize,
}

#[derive(Clone)]
struct FakeGoogle {
    base_url: String,
    shared: Arc<Mutex<FakeGoogleState>>,
}

impl FakeGoogle {
    async fn start() -> Self {
        let shared = Arc::new(Mutex::new(FakeGoogleState {
            valid_access_token: "google-access-initial".to_owned(),
            valid_refresh_token: "google-refresh-initial".to_owned(),
            picked_id: "picked_sheet_abc".to_owned(),
            modified_time: "2026-12-30T10:00:00Z".to_owned(),
            version: "1".to_owned(),
            rows: vec![
                vec![json!("id"), json!("region"), json!("total")],
                vec![json!(1), json!("North"), json!(100)],
                vec![json!(2), json!("South"), json!(200)],
            ],
            ..FakeGoogleState::default()
        }));

        let app = Router::new()
            .route("/google/authorize", get(fake_authorize))
            .route("/google/token", post(fake_token))
            .route("/drive/v3/files/{file_id}", get(fake_drive_file))
            .route("/sheets/v4/spreadsheets/{id}", get(fake_spreadsheet))
            .route(
                "/sheets/v4/spreadsheets/{id}/values:batchGet",
                get(fake_batch_get),
            )
            .with_state(Arc::clone(&shared));

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await });
        Self { base_url, shared }
    }
}

async fn fake_authorize(
    State(shared): State<Arc<Mutex<FakeGoogleState>>>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    assert_eq!(query.get("client_id").map(String::as_str), Some(CLIENT_ID));
    assert_eq!(
        query.get("scope").map(String::as_str),
        Some("https://www.googleapis.com/auth/drive.file")
    );
    assert_eq!(
        query.get("access_type").map(String::as_str),
        Some("offline")
    );
    let code = format!("auth-code-{}", Uuid::now_v7().simple());
    {
        let mut st = shared.lock().await;
        st.secrets_seen.push(code.clone());
        st.codes.insert(
            code.clone(),
            (
                query["code_challenge"].clone(),
                query["redirect_uri"].clone(),
            ),
        );
    }
    let mut back: Url = query["redirect_uri"].parse().unwrap();
    back.query_pairs_mut()
        .append_pair("code", &code)
        .append_pair("state", &query["state"]);
    Redirect::to(back.as_str()).into_response()
}

async fn fake_token(
    State(shared): State<Arc<Mutex<FakeGoogleState>>>,
    Form(form): Form<HashMap<String, String>>,
) -> Response {
    let mut st = shared.lock().await;
    if form.get("client_id").map(String::as_str) != Some(CLIENT_ID)
        || form.get("client_secret").map(String::as_str) != Some(CLIENT_SECRET)
    {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "invalid_client" })),
        )
            .into_response();
    }
    match form.get("grant_type").map(String::as_str) {
        Some("authorization_code") => {
            let code = form.get("code").cloned().unwrap_or_default();
            let verifier = form.get("code_verifier").cloned().unwrap_or_default();
            let Some((challenge, redirect_uri)) = st.codes.remove(&code) else {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "error": "invalid_grant" })),
                )
                    .into_response();
            };
            let computed =
                PkceCodeChallenge::from_code_verifier_sha256(&PkceCodeVerifier::new(verifier));
            if computed.as_str() != challenge
                || form.get("redirect_uri").map(String::as_str) != Some(&redirect_uri)
            {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "error": "invalid_grant" })),
                )
                    .into_response();
            }
            let access = format!("google-access-{}", Uuid::now_v7().simple());
            let refresh = format!("google-refresh-{}", Uuid::now_v7().simple());
            st.valid_access_token = access.clone();
            st.valid_refresh_token = refresh.clone();
            st.revoked = false;
            st.secrets_seen.push(access.clone());
            st.secrets_seen.push(refresh.clone());
            Json(json!({
                "access_token": access,
                "refresh_token": refresh,
                "token_type": "Bearer",
                "expires_in": 3600,
            }))
            .into_response()
        }
        Some("refresh_token") => {
            st.refresh_calls += 1;
            let sent = form.get("refresh_token").cloned().unwrap_or_default();
            st.secrets_seen.push(sent.clone());
            if st.revoked || sent != st.valid_refresh_token {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({
                        "error": "invalid_grant",
                        "error_description": "Token has been expired or revoked.",
                    })),
                )
                    .into_response();
            }
            let access = format!("google-access-{}", Uuid::now_v7().simple());
            let refresh = format!("google-refresh-{}", Uuid::now_v7().simple());
            st.valid_access_token = access.clone();
            st.valid_refresh_token = refresh.clone();
            st.secrets_seen.push(access.clone());
            st.secrets_seen.push(refresh.clone());
            Json(json!({
                "access_token": access,
                "refresh_token": refresh,
                "token_type": "Bearer",
                "expires_in": 3600,
            }))
            .into_response()
        }
        _ => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "unsupported_grant_type" })),
        )
            .into_response(),
    }
}

async fn fake_drive_file(
    State(shared): State<Arc<Mutex<FakeGoogleState>>>,
    Path(file_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let st = shared.lock().await;
    let bearer = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "));
    if st.revoked || bearer != Some(st.valid_access_token.as_str()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "unauthorized" })),
        )
            .into_response();
    }
    if file_id != st.picked_id {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": "not_found" }))).into_response();
    }
    Json(json!({
        "id": st.picked_id,
        "name": "Company Sales",
        "mimeType": "application/vnd.google-apps.spreadsheet",
        "modifiedTime": st.modified_time,
        "version": st.version,
    }))
    .into_response()
}

async fn fake_spreadsheet(
    State(shared): State<Arc<Mutex<FakeGoogleState>>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let st = shared.lock().await;
    let bearer = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "));
    if st.revoked || bearer != Some(st.valid_access_token.as_str()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "unauthorized" })),
        )
            .into_response();
    }
    if id != st.picked_id {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": "not_found" }))).into_response();
    }
    Json(json!({
        "properties": { "title": "Company Sales" },
        "sheets": [{ "properties": { "sheetId": 1, "title": "Sales", "sheetType": "GRID" } }],
    }))
    .into_response()
}

async fn fake_batch_get(
    State(shared): State<Arc<Mutex<FakeGoogleState>>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let mut st = shared.lock().await;
    st.values_calls += 1;
    let bearer = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "));
    if st.revoked || bearer != Some(st.valid_access_token.as_str()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "unauthorized" })),
        )
            .into_response();
    }
    if id != st.picked_id {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": "not_found" }))).into_response();
    }
    Json(json!({
        "valueRanges": [{ "range": "'Sales'", "majorDimension": "ROWS", "values": st.rows }]
    }))
    .into_response()
}

struct UserClient {
    token: String,
    app: Router,
    origin: String,
}

impl UserClient {
    async fn new(server: &TestServer) -> Self {
        let token = Uuid::now_v7().to_string();
        support::accounts::sign_in(&server.state.db, &token).await;
        Self {
            token,
            app: app::router(server.state.clone()),
            origin: server.state.config.public_origin.clone(),
        }
    }

    async fn req(&self, method: Method, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let mut builder = Request::builder()
            .method(method)
            .uri(path)
            .header(header::ORIGIN, &self.origin)
            .header(header::COOKIE, format!("d2d_session={}", self.token));
        let body = match body {
            Some(value) => {
                builder = builder.header(header::CONTENT_TYPE, "application/json");
                Body::from(value.to_string())
            }
            None => Body::empty(),
        };
        let response = support::send(&self.app, "198.51.100.1", builder.body(body).unwrap()).await;
        let status = response.status();
        let text = support::text(response).await;
        let parsed = if text.is_empty() {
            Value::Null
        } else {
            serde_json::from_str(&text).unwrap()
        };
        (status, parsed)
    }

    async fn raw_send(&self, request: Request<Body>) -> Response<Body> {
        support::send(&self.app, "198.51.100.1", request).await
    }

    async fn create_project(&self, name: &str) -> Uuid {
        let (status, body) = self
            .req(
                Method::POST,
                "/api/v1/projects",
                Some(json!({ "name": name })),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        body["id"].as_str().unwrap().parse().unwrap()
    }
}

struct RunningRunner {
    _keys: PublicKeys,
    peer: Peer,
    _stop: DropGuard,
}

async fn start_google_runner(
    server: &TestServer,
    folder: &TestFolder,
    pairing_code: &str,
    google_base: &str,
    clock: Arc<AtomicU64>,
) -> RunningRunner {
    let address = ServerAddress::parse(&format!("http://{}", server.address)).unwrap();
    let layout = DataLayout::init(folder, None).unwrap();
    let files = IdentityFiles::open(layout.root()).unwrap();
    let credentials = StoredCredentials::load(&address, files, Some(pairing_code)).unwrap();
    let keys = *credentials.identity().public();
    let identity = credentials.identity_arc();
    let secrets = Arc::new(SecretStore::open(&layout.secrets_dir()).unwrap());
    let source_secrets = Arc::new(SourceSecrets::new(secrets));
    let projects = Arc::new(ProjectRegistry::open(&layout, None).unwrap());
    let files = Files::for_tests(&layout, &projects);

    let (tx, mut rx) = watch::channel(Status::Connecting);
    let mut registry = ConnectorRegistry::new();
    let api = GoogleApiClient::for_test(
        format!("{google_base}/drive/v3"),
        format!("{google_base}/sheets/v4"),
    );
    let clock_fn = Arc::new(move || clock.load(Ordering::Relaxed));
    registry.register(Arc::new(GoogleSheetsConnector::for_test(
        Arc::clone(&files),
        Some(Arc::clone(&source_secrets)),
        Arc::new(PeerOAuthRefresher::new(rx.clone())),
        api,
        clock_fn,
    )));

    let handlers = features::handlers(FeatureContext {
        identity,
        source_secrets,
        projects,
        connectors: Arc::new(registry),
        files,
        agents: Arc::new(Agents::new(
            layout.clone(),
            Chats::open(&layout).unwrap(),
            TurnLimits::default(),
            Vec::new(),
        )),
        scripts: data2dash_runner::scripts::unavailable_for_context(
            &layout,
            data2dash_runner::launcher::UserSwitch::CurrentUser,
        ),
        queries: Arc::new(data2dash_runner::queries::Engine::open(layout.results_dir()).unwrap()),
    });

    let network = Network {
        proxy: ProxySettings::default(),
        trust: Trust::only(RootCertStore::empty()),
    };
    let client = Client {
        timing: FAST,
        ..Client::new(address, network, credentials, handlers)
    };
    let stop = CancellationToken::new();
    tokio::spawn(client.run(tx, stop.clone()));
    let peer = timeout(PATIENCE, rx.wait_for(|s| matches!(s, Status::Online(_))))
        .await
        .expect("runner connects")
        .unwrap()
        .clone();
    let Status::Online(peer) = peer else {
        unreachable!("wait_for matched Status::Online");
    };
    RunningRunner {
        _keys: keys,
        peer,
        _stop: stop.drop_guard(),
    }
}

async fn run_oauth_and_extract_fragment(
    user: &UserClient,
    _fake: &FakeGoogle,
    project_id: Uuid,
    source_id: Option<Uuid>,
    picker: bool,
) -> HashMap<String, String> {
    let start_req = Request::post(format!(
        "/api/v1/projects/{project_id}/sources/oauth/google/start"
    ))
    .header(header::ORIGIN, &user.origin)
    .header(header::COOKIE, format!("d2d_session={}", user.token))
    .header(header::CONTENT_TYPE, "application/json")
    .body(Body::from(
        json!({ "kind": "google_sheets", "source_id": source_id, "picker": picker }).to_string(),
    ))
    .unwrap();
    let start_res = user.raw_send(start_req).await;
    assert_eq!(start_res.status(), StatusCode::OK);
    let flow_cookie = start_res
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .map(|s| s.split(';').next().unwrap().to_owned())
        .find(|s| s.starts_with("d2d_source_oauth=") || s.starts_with("__Host-d2d_source_oauth="))
        .unwrap();
    let start_json = support::json(start_res).await;
    let auth_url = start_json["url"].as_str().unwrap();

    // Browser visits fake Google authorize endpoint and gets redirected back to callback.
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let google_res = http.get(auth_url).send().await.unwrap();
    assert_eq!(google_res.status().as_u16(), 303);
    let callback_url: Url = google_res.headers()["location"]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(callback_url.path(), "/api/sources/oauth/google/callback");

    let cb_req = Request::get(format!(
        "{}?{}",
        callback_url.path(),
        callback_url.query().unwrap()
    ))
    .header(
        header::COOKIE,
        format!("d2d_session={}; {flow_cookie}", user.token),
    )
    .body(Body::empty())
    .unwrap();
    let cb_res = user.raw_send(cb_req).await;
    assert_eq!(cb_res.status(), StatusCode::SEE_OTHER);
    assert_eq!(cb_res.headers()[header::CACHE_CONTROL], "no-store");
    let redirect: Url = cb_res.headers()["location"]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(redirect.path(), "/sources/oauth/callback");
    assert!(redirect.query().is_none());
    url::form_urlencoded::parse(redirect.fragment().unwrap().as_bytes())
        .into_owned()
        .collect()
}

#[derive(Clone, Default)]
struct LogSink(Arc<std::sync::Mutex<String>>);

impl tracing_subscriber::Layer<tracing_subscriber::Registry> for LogSink {
    fn on_event(
        &self,
        event: &tracing::Event<'_>,
        _ctx: tracing_subscriber::layer::Context<'_, tracing_subscriber::Registry>,
    ) {
        let mut msg = String::new();
        struct Visitor<'a>(&'a mut String);
        impl tracing::field::Visit for Visitor<'_> {
            fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
                self.0.push_str(&format!(" {}={:?}", field.name(), value));
            }
        }
        event.record(&mut Visitor(&mut msg));
        self.0.lock().unwrap().push_str(&msg);
    }
}

#[sqlx::test]
async fn app_hides_google_sheets_and_keeps_strict_csp_without_settings(db: PgPool) {
    let dir = TestFolder::new();
    std::fs::create_dir(dir.join("assets")).unwrap();
    std::fs::write(dir.join("index.html"), "<title>app</title>").unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let public_url = format!("http://{}", listener.local_addr().unwrap());
    let server = serve(
        AppState::new(
            db,
            support::config(&[
                ("D2D_PUBLIC_URL", &public_url),
                ("D2D_WEB_DIR", dir.to_str().unwrap()),
            ]),
        ),
        Router::new(),
        listener,
    )
    .await;
    let user = UserClient::new(&server).await;
    let project_id = user.create_project("NoGoogle").await;
    let (status, pair) = user
        .req(
            Method::POST,
            "/api/v1/runners",
            Some(json!({ "name": "R" })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let runner_id: Uuid = pair["runner"]["id"].as_str().unwrap().parse().unwrap();
    let code = pair["pairing"]["code"].as_str().unwrap();
    let fake = FakeGoogle::start().await;
    let folder = TestFolder::new();
    let clock = Arc::new(AtomicU64::new(1_700_000_000));
    let _runner = start_google_runner(&server, &folder, code, &fake.base_url, clock).await;
    runner_support::known(&server.state, runner_id).await;
    let (status, _) = user
        .req(
            Method::PATCH,
            &format!("/api/v1/projects/{project_id}"),
            Some(json!({ "runner_id": runner_id })),
        )
        .await;
    assert_eq!(status, StatusCode::OK);

    let (status, connectors) = user
        .req(
            Method::GET,
            &format!("/api/v1/projects/{project_id}/connectors"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert!(connectors.as_array().unwrap().is_empty());

    let (status, cfg) = user
        .req(
            Method::GET,
            &format!("/api/v1/projects/{project_id}/sources/oauth/google"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(cfg["configured"], false);

    let (status, start_err) = user
        .req(
            Method::POST,
            &format!("/api/v1/projects/{project_id}/sources/oauth/google/start"),
            Some(json!({ "kind": "google_sheets" })),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(start_err["code"], "oauth_not_configured");

    // Without settings, even the Picker route keeps strict `script-src 'self'`.
    let page = support::get(
        &user.app,
        &format!("/projects/{project_id}/sources/new?kind=google_sheets"),
    )
    .await;
    let policy = page.headers()["content-security-policy"].to_str().unwrap();
    assert!(policy.contains("script-src 'self';"), "{policy}");
}

#[sqlx::test]
async fn google_sheets_full_flow_refuses_unpicked_refreshes_and_leaves_no_token_in_db_or_logs(
    db: PgPool,
) {
    let log_sink = LogSink::default();
    let subscriber = tracing_subscriber::registry().with(log_sink.clone());
    let _guard = tracing::subscriber::set_default(subscriber);

    let fake = FakeGoogle::start().await;
    let web_dir = TestFolder::new();
    std::fs::write(web_dir.join("index.html"), "<title>app</title>").unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let public_url = format!("http://{}", listener.local_addr().unwrap());
    let mut state = AppState::new(
        db.clone(),
        support::config(&[
            ("D2D_PUBLIC_URL", &public_url),
            ("D2D_GOOGLE_CLIENT_ID", CLIENT_ID),
            ("D2D_GOOGLE_CLIENT_SECRET", CLIENT_SECRET),
            ("D2D_GOOGLE_PICKER_KEY", PICKER_KEY),
            ("D2D_WEB_DIR", web_dir.to_str().unwrap()),
        ]),
    );
    state.use_source_oauth_at(&fake.base_url);
    let server = serve(state, Router::new(), listener).await;

    let user = UserClient::new(&server).await;
    let project_id = user.create_project("SheetsProj").await;
    let (_, pair) = user
        .req(
            Method::POST,
            "/api/v1/runners",
            Some(json!({ "name": "R" })),
        )
        .await;
    let runner_id: Uuid = pair["runner"]["id"].as_str().unwrap().parse().unwrap();
    let code = pair["pairing"]["code"].as_str().unwrap();
    let clock = Arc::new(AtomicU64::new(1_700_000_000));
    let folder = TestFolder::new();
    let _runner =
        start_google_runner(&server, &folder, code, &fake.base_url, Arc::clone(&clock)).await;
    runner_support::known(&server.state, runner_id).await;
    let (status, attached) = user
        .req(
            Method::PATCH,
            &format!("/api/v1/projects/{project_id}"),
            Some(json!({ "runner_id": runner_id })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{attached}");

    // 1. CSP is relaxed ONLY on `/projects/{id}/sources/new?kind=google_sheets`.
    let picker_page = support::get(
        &user.app,
        &format!("/projects/{project_id}/sources/new?kind=google_sheets"),
    )
    .await;
    let picker_csp = picker_page.headers()["content-security-policy"]
        .to_str()
        .unwrap();
    assert!(
        picker_csp.contains("https://apis.google.com https://www.gstatic.com"),
        "{picker_csp}"
    );
    assert!(
        picker_csp.contains("frame-src 'self' https://docs.google.com"),
        "{picker_csp}"
    );
    let sources_page = support::get(&user.app, &format!("/projects/{project_id}/sources")).await;
    assert!(
        sources_page.headers()["content-security-policy"]
            .to_str()
            .unwrap()
            .contains("script-src 'self';")
    );

    // 2. OAuth config exposes public picker_key & app_id, never client_secret.
    let (status, oauth_cfg) = user
        .req(
            Method::GET,
            &format!("/api/v1/projects/{project_id}/sources/oauth/google"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(oauth_cfg["configured"], true);
    assert_eq!(oauth_cfg["picker_key"], PICKER_KEY);
    assert_eq!(oauth_cfg["app_id"], "123456789012");

    // 3. Complete OAuth flow -> callback seals token for runner & deletes flow row.
    let fragment = run_oauth_and_extract_fragment(&user, &fake, project_id, None, true).await;
    let sealed: Value = serde_json::from_str(&fragment["sealed_secret"]).unwrap();
    assert!(fragment.contains_key("picker_token"));

    // 4. Request for an unpicked file is refused.
    let (status, test_unpicked) = user
        .req(
            Method::POST,
            &format!("/api/v1/projects/{project_id}/sources/test"),
            Some(json!({
                "kind": "google_sheets",
                "config": { "spreadsheet_id": "some_unpicked_file" },
                "sealed_secret": sealed,
            })),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(test_unpicked["ok"], false);
    assert_eq!(test_unpicked["error"]["code"], "permission_denied");

    // 5. Picked file passes test & creates source + discovers catalog.
    let (status, test_picked) = user
        .req(
            Method::POST,
            &format!("/api/v1/projects/{project_id}/sources/test"),
            Some(json!({
                "kind": "google_sheets",
                "config": { "spreadsheet_id": "picked_sheet_abc", "refresh_interval_minutes": 5 },
                "sealed_secret": sealed,
            })),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(test_picked["ok"], true, "{test_picked}");

    let mut events = browser::open_as(&server, &user.token).await;
    let (status, created) = user
        .req(
            Method::POST,
            &format!("/api/v1/projects/{project_id}/sources"),
            Some(json!({
                "name": "Company Sales",
                "kind": "google_sheets",
                "config": { "spreadsheet_id": "picked_sheet_abc", "refresh_interval_minutes": 5 },
                "sealed_secret": sealed,
            })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let source_id: Uuid = created["id"].as_str().unwrap().parse().unwrap();

    loop {
        let ev = next_event(&mut events).await;
        if ev["type"] == "source_discovery"
            && ev["source_id"] == source_id.to_string()
            && ev["status"] != "running"
        {
            assert_eq!(ev["status"], "succeeded", "{ev}");
            break;
        }
    }

    let (_, tables) = user
        .req(
            Method::GET,
            &format!("/api/v1/projects/{project_id}/sources/{source_id}/tables"),
            None,
        )
        .await;
    let table_id = tables[0]["id"].as_str().unwrap();

    // 6. Preview rows reads initial 2 rows; advancing past interval & modifying sheet re-reads 3 rows!
    let (status, page1) = user
        .req(
            Method::POST,
            &format!("/api/v1/projects/{project_id}/sources/{source_id}/tables/{table_id}/rows"),
            Some(json!({})),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(page1["rows"].as_array().unwrap().len(), 2);

    {
        let mut st = fake.shared.lock().await;
        st.modified_time = "2026-12-30T10:10:00Z".to_owned();
        st.version = "2".to_owned();
        st.rows.push(vec![json!(3), json!("Central"), json!(300)]);
    }
    clock.store(1_700_000_500, Ordering::Relaxed);
    let (status, page2) = user
        .req(
            Method::POST,
            &format!("/api/v1/projects/{project_id}/sources/{source_id}/tables/{table_id}/rows"),
            Some(json!({})),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(page2["rows"].as_array().unwrap().len(), 3);

    // 7. Token renewal: expire access token on fake Google -> runner refreshes via server WS RPC!
    {
        let mut st = fake.shared.lock().await;
        st.valid_access_token = "google-access-rotated-on-server".to_owned();
    }
    clock.store(1_700_001_000, Ordering::Relaxed);
    let (status, _) = user
        .req(
            Method::POST,
            &format!("/api/v1/projects/{project_id}/sources/{source_id}/refresh"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    loop {
        let ev = next_event(&mut events).await;
        if ev["type"] == "source_discovery"
            && ev["source_id"] == source_id.to_string()
            && ev["status"] != "running"
        {
            assert_eq!(ev["status"], "succeeded", "{ev}");
            break;
        }
    }
    assert_eq!(fake.shared.lock().await.refresh_calls, 1);

    // 8. Access revoked -> discovery fails with `source_auth_failed`, then Reconnect restores it!
    {
        fake.shared.lock().await.revoked = true;
    }
    let (status, _) = user
        .req(
            Method::POST,
            &format!("/api/v1/projects/{project_id}/sources/{source_id}/refresh"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    loop {
        let ev = next_event(&mut events).await;
        if ev["type"] == "source_discovery"
            && ev["source_id"] == source_id.to_string()
            && ev["status"] != "running"
        {
            assert_eq!(ev["status"], "failed");
            assert_eq!(ev["error_code"], "source_auth_failed");
            break;
        }
    }

    // In-place Reconnect via OAuth omits `picker_token`, while re-pick (`picker: true`) keeps it.
    let repick_frag =
        run_oauth_and_extract_fragment(&user, &fake, project_id, Some(source_id), true).await;
    assert!(repick_frag.contains_key("picker_token"));

    let reconnect_frag =
        run_oauth_and_extract_fragment(&user, &fake, project_id, Some(source_id), false).await;
    assert!(!reconnect_frag.contains_key("picker_token"));
    let new_sealed: Value = serde_json::from_str(&reconnect_frag["sealed_secret"]).unwrap();
    let (status, _) = user
        .req(
            Method::PATCH,
            &format!("/api/v1/projects/{project_id}/sources/{source_id}"),
            Some(json!({ "sealed_secret": new_sealed })),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = user
        .req(
            Method::POST,
            &format!("/api/v1/projects/{project_id}/sources/{source_id}/refresh"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    loop {
        let ev = next_event(&mut events).await;
        if ev["type"] == "source_discovery"
            && ev["source_id"] == source_id.to_string()
            && ev["status"] != "running"
        {
            assert_eq!(ev["status"], "succeeded");
            break;
        }
    }

    // 9. Verify NO Google token or client secret ever touched the database or logs!
    let flow_rows: i64 = sqlx::query_scalar("SELECT count(*) FROM source_oauth_flows")
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(flow_rows, 0);

    let source_configs: Vec<String> = sqlx::query("SELECT config::text AS cfg FROM sources")
        .fetch_all(&db)
        .await
        .unwrap()
        .into_iter()
        .map(|row| row.get("cfg"))
        .collect();
    let logs = log_sink.0.lock().unwrap().clone();
    let all_secrets = fake.shared.lock().await.secrets_seen.clone();
    assert!(!all_secrets.is_empty());
    for secret in all_secrets.iter().chain(&[CLIENT_SECRET.to_owned()]) {
        assert!(!logs.contains(secret), "secret leaked to logs");
        for cfg in &source_configs {
            assert!(!cfg.contains(secret), "secret leaked to DB config");
        }
    }
    let _ = Duration::from_secs(0);
}

#[sqlx::test]
async fn oauth_refresh_is_bound_to_owning_runner_source_config_and_rate_limit(db: PgPool) {
    let fake = FakeGoogle::start().await;

    // 1. Even when Google login OAuth is configured, `oauth.refresh` must be refused when
    //    `D2D_GOOGLE_PICKER_KEY` is missing (`google_sheets_ready() == false`).
    let listener_off = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url_off = format!("http://{}", listener_off.local_addr().unwrap());
    let mut state_off = AppState::new(
        db.clone(),
        support::config(&[
            ("D2D_PUBLIC_URL", &url_off),
            ("D2D_GOOGLE_CLIENT_ID", CLIENT_ID),
            ("D2D_GOOGLE_CLIENT_SECRET", CLIENT_SECRET),
        ]),
    );
    state_off.use_source_oauth_at(&fake.base_url);
    let server_off = serve(state_off, Router::new(), listener_off).await;
    let user_off = UserClient::new(&server_off).await;
    let proj_off = user_off.create_project("LoginOnly").await;
    let (_, pair_off) = user_off
        .req(
            Method::POST,
            "/api/v1/runners",
            Some(json!({ "name": "ROff" })),
        )
        .await;
    let runner_off_id: Uuid = pair_off["runner"]["id"].as_str().unwrap().parse().unwrap();
    let folder_off = TestFolder::new();
    let runner_off = start_google_runner(
        &server_off,
        &folder_off,
        pair_off["pairing"]["code"].as_str().unwrap(),
        &fake.base_url,
        Arc::new(AtomicU64::new(1_700_000_000)),
    )
    .await;
    runner_support::known(&server_off.state, runner_off_id).await;
    let source_off_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO sources (id, project_id, runner_id, name, kind) VALUES ($1, $2, $3, 'S', 'google_sheets')",
    )
    .bind(source_off_id)
    .bind(proj_off)
    .bind(runner_off_id)
    .execute(&db)
    .await
    .unwrap();
    let call_off = runner_off
        .peer
        .call(
            RefreshOAuthToken {
                source_id: source_off_id,
                provider: "google".to_owned(),
                refresh_token: "some-refresh".to_owned(),
                binding: compute_refresh_binding(
                    CLIENT_SECRET,
                    runner_off_id,
                    proj_off,
                    "google_sheets",
                    "some-refresh",
                ),
            },
            PATIENCE,
        )
        .await
        .unwrap();
    let Err(CallError::Failed(failure)) = call_off.answer().await else {
        panic!("expected oauth_not_configured failure when D2D_GOOGLE_PICKER_KEY is unset");
    };
    assert_eq!(failure.code, "oauth_not_configured");
    drop(runner_off);

    // 2. Full Google Sheets configuration: verify runner ownership, kind match, token binding, and rate limit.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let public_url = format!("http://{}", listener.local_addr().unwrap());
    let mut state = AppState::new(
        db.clone(),
        support::config(&[
            ("D2D_PUBLIC_URL", &public_url),
            ("D2D_GOOGLE_CLIENT_ID", CLIENT_ID),
            ("D2D_GOOGLE_CLIENT_SECRET", CLIENT_SECRET),
            ("D2D_GOOGLE_PICKER_KEY", PICKER_KEY),
        ]),
    );
    state.use_source_oauth_at(&fake.base_url);
    let server = serve(state, Router::new(), listener).await;

    let user_a = UserClient::new(&server).await;
    let proj_a = user_a.create_project("ProjA").await;
    let (_, pair_a) = user_a
        .req(
            Method::POST,
            "/api/v1/runners",
            Some(json!({ "name": "RA" })),
        )
        .await;
    let runner_a_id: Uuid = pair_a["runner"]["id"].as_str().unwrap().parse().unwrap();
    let folder_a = TestFolder::new();
    let runner_a = start_google_runner(
        &server,
        &folder_a,
        pair_a["pairing"]["code"].as_str().unwrap(),
        &fake.base_url,
        Arc::new(AtomicU64::new(1_700_000_000)),
    )
    .await;
    runner_support::known(&server.state, runner_a_id).await;
    user_a
        .req(
            Method::PATCH,
            &format!("/api/v1/projects/{proj_a}"),
            Some(json!({ "runner_id": runner_a_id })),
        )
        .await;

    let frag_a = run_oauth_and_extract_fragment(&user_a, &fake, proj_a, None, true).await;
    let sealed_a: Value = serde_json::from_str(&frag_a["sealed_secret"]).unwrap();
    let (_, created_a) = user_a
        .req(
            Method::POST,
            &format!("/api/v1/projects/{proj_a}/sources"),
            Some(json!({
                "name": "Sheet A",
                "kind": "google_sheets",
                "config": { "spreadsheet_id": "picked_sheet_abc", "refresh_interval_minutes": 5 },
                "sealed_secret": sealed_a,
            })),
        )
        .await;
    let source_a_id: Uuid = created_a["id"].as_str().unwrap().parse().unwrap();
    let refresh_a = fake.shared.lock().await.valid_refresh_token.clone();
    let binding_a = compute_refresh_binding(
        CLIENT_SECRET,
        runner_a_id,
        proj_a,
        "google_sheets",
        &refresh_a,
    );

    // Runner B belongs to another user and owns both a Postgres source and its own Google Sheets source.
    let user_b = UserClient::new(&server).await;
    let proj_b = user_b.create_project("ProjB").await;
    let (_, pair_b) = user_b
        .req(
            Method::POST,
            "/api/v1/runners",
            Some(json!({ "name": "RB" })),
        )
        .await;
    let runner_b_id: Uuid = pair_b["runner"]["id"].as_str().unwrap().parse().unwrap();
    let folder_b = TestFolder::new();
    let runner_b = start_google_runner(
        &server,
        &folder_b,
        pair_b["pairing"]["code"].as_str().unwrap(),
        &fake.base_url,
        Arc::new(AtomicU64::new(1_700_000_000)),
    )
    .await;
    runner_support::known(&server.state, runner_b_id).await;
    let pg_b_id = Uuid::now_v7();
    let gsheet_b_id = Uuid::now_v7();
    for (id, name, kind) in [
        (pg_b_id, "PgB", "postgres"),
        (gsheet_b_id, "GsheetB", "google_sheets"),
    ] {
        sqlx::query(
            "INSERT INTO sources (id, project_id, runner_id, name, kind) VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(id)
        .bind(proj_b)
        .bind(runner_b_id)
        .bind(name)
        .bind(kind)
        .execute(&db)
        .await
        .unwrap();
    }

    // (a) Runner B cannot refresh Source A's token using Source A's ID.
    let err = runner_b
        .peer
        .call(
            RefreshOAuthToken {
                source_id: source_a_id,
                provider: "google".to_owned(),
                refresh_token: refresh_a.clone(),
                binding: binding_a.clone(),
            },
            PATIENCE,
        )
        .await
        .unwrap()
        .answer()
        .await
        .unwrap_err();
    assert!(
        matches!(err, CallError::Failed(ref f) if f.code == "forbidden"),
        "{err:?}"
    );

    // (b) Runner B cannot refresh against its own non-Google source.
    let err = runner_b
        .peer
        .call(
            RefreshOAuthToken {
                source_id: pg_b_id,
                provider: "google".to_owned(),
                refresh_token: refresh_a.clone(),
                binding: binding_a.clone(),
            },
            PATIENCE,
        )
        .await
        .unwrap()
        .answer()
        .await
        .unwrap_err();
    assert!(
        matches!(err, CallError::Failed(ref f) if f.code == "forbidden"),
        "{err:?}"
    );

    // (c) Runner B cannot smuggle Runner A's refresh token under Runner B's own Google Sheets source.
    let err = runner_b
        .peer
        .call(
            RefreshOAuthToken {
                source_id: gsheet_b_id,
                provider: "google".to_owned(),
                refresh_token: refresh_a.clone(),
                binding: binding_a.clone(),
            },
            PATIENCE,
        )
        .await
        .unwrap()
        .answer()
        .await
        .unwrap_err();
    assert!(
        matches!(err, CallError::Failed(ref f) if f.code == "forbidden"),
        "{err:?}"
    );

    // (d) Runner A's genuine source + binding refreshes cleanly, rotates binding, and hits per-runner rate limit.
    let mut cur_refresh = refresh_a;
    let mut cur_binding = binding_a;
    let mut rate_limited = false;
    for _ in 0..12 {
        let res = runner_a
            .peer
            .call(
                RefreshOAuthToken {
                    source_id: source_a_id,
                    provider: "google".to_owned(),
                    refresh_token: cur_refresh.clone(),
                    binding: cur_binding.clone(),
                },
                PATIENCE,
            )
            .await
            .unwrap()
            .answer()
            .await;
        match res {
            Ok(ans) => {
                cur_refresh = ans.refresh_token.expect("rotated refresh token");
                cur_binding = ans.binding.expect("rotated binding");
            }
            Err(CallError::Failed(ref f)) if f.code == "rate_limited" => {
                rate_limited = true;
                break;
            }
            Err(other) => panic!("unexpected refresh error: {other:?}"),
        }
    }
    assert!(rate_limited, "expected per-runner rate limit after burst");
}

#[sqlx::test]
async fn oauth_callback_and_start_reject_bad_csrf_replay_wrong_user_bad_next_and_foreign_source(
    db: PgPool,
) {
    let fake = FakeGoogle::start().await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let public_url = format!("http://{}", listener.local_addr().unwrap());
    let mut state = AppState::new(
        db.clone(),
        support::config(&[
            ("D2D_PUBLIC_URL", &public_url),
            ("D2D_GOOGLE_CLIENT_ID", CLIENT_ID),
            ("D2D_GOOGLE_CLIENT_SECRET", CLIENT_SECRET),
            ("D2D_GOOGLE_PICKER_KEY", PICKER_KEY),
        ]),
    );
    state.use_source_oauth_at(&fake.base_url);
    let server = serve(state, Router::new(), listener).await;

    let user_a = UserClient::new(&server).await;
    let proj_a = user_a.create_project("ProjA").await;
    let (_, pair_a) = user_a
        .req(
            Method::POST,
            "/api/v1/runners",
            Some(json!({ "name": "RA" })),
        )
        .await;
    let runner_a_id: Uuid = pair_a["runner"]["id"].as_str().unwrap().parse().unwrap();
    let folder_a = TestFolder::new();
    let _runner_a = start_google_runner(
        &server,
        &folder_a,
        pair_a["pairing"]["code"].as_str().unwrap(),
        &fake.base_url,
        Arc::new(AtomicU64::new(1_700_000_000)),
    )
    .await;
    runner_support::known(&server.state, runner_a_id).await;
    user_a
        .req(
            Method::PATCH,
            &format!("/api/v1/projects/{proj_a}"),
            Some(json!({ "runner_id": runner_a_id })),
        )
        .await;

    // 1. Reject unsafe `next` paths (protocol-relative `//` and backslashes `\`).
    for bad_next in ["//evil.example/steal", "/\\evil.example/steal"] {
        let (status, _) = user_a
            .req(
                Method::POST,
                &format!("/api/v1/projects/{proj_a}/sources/oauth/google/start"),
                Some(json!({ "kind": "google_sheets", "next": bad_next })),
            )
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "bad next={bad_next}");
    }

    // 2. Reject a `source_id` belonging to another project.
    let user_b = UserClient::new(&server).await;
    let proj_b = user_b.create_project("ProjB").await;
    let foreign_source = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO sources (id, project_id, runner_id, name, kind) VALUES ($1, $2, $3, 'Foreign', 'google_sheets')",
    )
    .bind(foreign_source)
    .bind(proj_b)
    .bind(runner_a_id)
    .execute(&db)
    .await
    .unwrap();
    let (status, _) = user_a
        .req(
            Method::POST,
            &format!("/api/v1/projects/{proj_a}/sources/oauth/google/start"),
            Some(json!({ "kind": "google_sheets", "source_id": foreign_source })),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // 3. Start valid flow and obtain callback query + flow cookie.
    let start_req = Request::post(format!(
        "/api/v1/projects/{proj_a}/sources/oauth/google/start"
    ))
    .header(header::ORIGIN, &user_a.origin)
    .header(header::COOKIE, format!("d2d_session={}", user_a.token))
    .header(header::CONTENT_TYPE, "application/json")
    .body(Body::from(
        json!({ "kind": "google_sheets", "picker": true }).to_string(),
    ))
    .unwrap();
    let start_res = user_a.raw_send(start_req).await;
    assert_eq!(start_res.status(), StatusCode::OK);
    let flow_cookie = start_res
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .map(|s| s.split(';').next().unwrap().to_owned())
        .find(|s| s.starts_with("d2d_source_oauth=") || s.starts_with("__Host-d2d_source_oauth="))
        .unwrap();
    let start_json = support::json(start_res).await;
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let google_res = http
        .get(start_json["url"].as_str().unwrap())
        .send()
        .await
        .unwrap();
    let cb_url: Url = google_res.headers()["location"]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    let cb_uri = format!("{}?{}", cb_url.path(), cb_url.query().unwrap());

    // 4. Missing `d2d_source_oauth` cookie -> `oauth_state_invalid` + `Cache-Control: no-store`.
    let no_cookie_res = user_a
        .raw_send(
            Request::get(&cb_uri)
                .header(header::COOKIE, format!("d2d_session={}", user_a.token))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(no_cookie_res.status(), StatusCode::SEE_OTHER);
    assert_eq!(no_cookie_res.headers()[header::CACHE_CONTROL], "no-store");
    assert!(
        no_cookie_res.headers()["location"]
            .to_str()
            .unwrap()
            .contains("error=oauth_state_invalid")
    );

    // 5. Mismatched `state` -> `oauth_state_invalid` + `Cache-Control: no-store`.
    let bad_state_res = user_a
        .raw_send(
            Request::get(format!("{}?state=wrong&code=abc", cb_url.path()))
                .header(
                    header::COOKIE,
                    format!("d2d_session={}; {flow_cookie}", user_a.token),
                )
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(bad_state_res.status(), StatusCode::SEE_OTHER);
    assert_eq!(bad_state_res.headers()[header::CACHE_CONTROL], "no-store");
    assert!(
        bad_state_res.headers()["location"]
            .to_str()
            .unwrap()
            .contains("error=oauth_state_invalid")
    );

    // 6. Wrong `d2d_session` user consumes one-time flow and gets `not_logged_in`,
    //    and replaying the same state/cookie afterwards gets `oauth_state_invalid`.
    let wrong_user_res = user_a
        .raw_send(
            Request::get(&cb_uri)
                .header(
                    header::COOKIE,
                    format!("d2d_session={}; {flow_cookie}", user_b.token),
                )
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(wrong_user_res.status(), StatusCode::SEE_OTHER);
    assert_eq!(wrong_user_res.headers()[header::CACHE_CONTROL], "no-store");
    assert!(
        wrong_user_res.headers()["location"]
            .to_str()
            .unwrap()
            .contains("error=not_logged_in")
    );

    let replay_res = user_a
        .raw_send(
            Request::get(&cb_uri)
                .header(
                    header::COOKIE,
                    format!("d2d_session={}; {flow_cookie}", user_a.token),
                )
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(replay_res.status(), StatusCode::SEE_OTHER);
    assert_eq!(replay_res.headers()[header::CACHE_CONTROL], "no-store");
    assert!(
        replay_res.headers()["location"]
            .to_str()
            .unwrap()
            .contains("error=oauth_state_invalid")
    );
}
