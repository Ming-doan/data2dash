//! End-to-end server + runner + worker tests for SQLite sources:
//! - #21 upload reuse (upload .sqlite, create source, discover catalog, replace file, delete)
//! - /data/import listing (missing folder vs populated folder, non-member 404)
//! - /data/import source creation & discovery on a brand-new project with no prior uploads

mod runner_support;
mod support;

use std::{fs, sync::Arc, time::Duration};

use axum::{
    Router,
    body::{Body, Bytes},
    http::{Method, Request, StatusCode, header},
};
use data2dash_protocol::identity::PairingCode;
use data2dash_runner::{
    agents::{Agents, Chats, TurnLimits},
    client::{Client, Status},
    connect::{Network, ProxySettings, ServerAddress, Trust},
    connectors::{ConnectorRegistry, file, source_secrets::SourceSecrets, sqlite::SqliteConnector},
    credentials::StoredCredentials,
    features::{self, FeatureContext},
    files::Files,
    identity::IdentityFiles,
    layout::DataLayout,
    projects::ProjectRegistry,
    secrets::SecretStore,
};
use data2dash_server::app;
use runner_support::{
    FAST, TestServer, known,
    pairing::{Owner, start},
};
use rusqlite::Connection;
use rustls::RootCertStore;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use tokio::{sync::watch, time::timeout};
use tokio_util::sync::{CancellationToken, DropGuard};
use uuid::Uuid;

use support::folder::TestFolder;

const PATIENCE: Duration = Duration::from_secs(60);

fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

struct User {
    token: String,
    app: Router,
    origin: String,
}

impl User {
    fn builder(&self, method: Method, path: &str) -> axum::http::request::Builder {
        Request::builder()
            .method(method)
            .uri(path)
            .header(header::ORIGIN, &self.origin)
            .header(header::COOKIE, format!("d2d_session={}", self.token))
    }

    async fn send(&self, request: Request<Body>) -> (StatusCode, Value) {
        let response = support::send(&self.app, "198.51.100.1", request).await;
        let status = response.status();
        let text = support::text(response).await;
        let body = if text.is_empty() {
            Value::Null
        } else {
            serde_json::from_str(&text).unwrap_or(Value::String(text))
        };
        (status, body)
    }

    async fn req(&self, method: Method, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let mut builder = self.builder(method, path);
        let body = match body {
            Some(val) => {
                builder = builder.header(header::CONTENT_TYPE, "application/json");
                Body::from(val.to_string())
            }
            None => Body::empty(),
        };
        self.send(builder.body(body).unwrap()).await
    }
}

fn build_files(
    layout: &DataLayout,
    projects: &Arc<ProjectRegistry>,
    import_dir: std::path::PathBuf,
) -> Arc<Files> {
    let launcher = data2dash_runner::launcher::Launcher::new(
        layout.clone(),
        data2dash_runner::launcher::UserSwitch::CurrentUser,
    );
    let worker = Arc::new(data2dash_runner::worker::Worker::new(launcher));
    Arc::new(Files::new(layout.clone(), Arc::clone(projects), worker).with_import_dir(import_dir))
}

async fn start_sqlite_runner(
    server: &TestServer,
    folder: &TestFolder,
    import_dir: std::path::PathBuf,
    code: &PairingCode,
) -> DropGuard {
    let address = ServerAddress::parse(&format!("http://{}", server.address)).unwrap();
    let layout = DataLayout::init(folder, None).unwrap();
    let identity_files = IdentityFiles::open(layout.root()).unwrap();
    let code_str = code.to_string();
    let credentials = StoredCredentials::load(&address, identity_files, Some(&code_str)).unwrap();
    let secrets = Arc::new(SecretStore::open(&layout.secrets_dir()).unwrap());
    let projects = Arc::new(ProjectRegistry::open(&layout, None).unwrap());
    let files = build_files(&layout, &projects, import_dir);
    let mut connectors = ConnectorRegistry::new();
    connectors.register(Arc::new(SqliteConnector::new(Arc::clone(&files))));
    for connector in file::connectors(&files) {
        connectors.register(connector);
    }
    let chats = Chats::open(&layout).unwrap();
    let agents = Agents::new(layout.clone(), chats, TurnLimits::default(), Vec::new());
    let handlers = features::handlers(FeatureContext {
        identity: credentials.identity_arc(),
        source_secrets: Arc::new(SourceSecrets::new(secrets)),
        projects,
        connectors: Arc::new(connectors),
        files,
        agents: Arc::new(agents),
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
    let (tx, mut rx) = watch::channel(Status::Connecting);
    tokio::spawn(client.run(tx, stop.clone()));
    timeout(PATIENCE, rx.wait_for(|s| matches!(s, Status::Online(_))))
        .await
        .expect("runner connects")
        .unwrap();
    stop.drop_guard()
}

fn sqlite_bytes_v1() -> Vec<u8> {
    let dir = TestFolder::new();
    let path = dir.join("v1.sqlite");
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(
        "CREATE TABLE customers(id INTEGER PRIMARY KEY, name TEXT NOT NULL);
         CREATE TABLE orders(
             id INTEGER PRIMARY KEY,
             customer_id INTEGER NOT NULL REFERENCES customers(id),
             amount INTEGER NOT NULL
         );
         INSERT INTO customers VALUES (1, 'An');
         INSERT INTO orders VALUES (1, 1, 500);",
    )
    .unwrap();
    drop(conn);
    fs::read(&path).unwrap()
}

fn sqlite_bytes_v2() -> Vec<u8> {
    let dir = TestFolder::new();
    let path = dir.join("v2.sqlite");
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(
        "CREATE TABLE customers(id INTEGER PRIMARY KEY, name TEXT NOT NULL);
         CREATE TABLE orders(
             id INTEGER PRIMARY KEY,
             customer_id INTEGER NOT NULL REFERENCES customers(id),
             amount INTEGER NOT NULL,
             note TEXT
         );
         INSERT INTO customers VALUES (1, 'Binh');
         INSERT INTO orders VALUES (1, 1, 900, 'urgent');",
    )
    .unwrap();
    drop(conn);
    fs::read(&path).unwrap()
}

async fn upload_sqlite(user: &User, project_id: Uuid, name: &str, bytes: &[u8]) -> String {
    let (st, created) = user
        .req(
            Method::POST,
            &format!("/api/v1/projects/{project_id}/files"),
            Some(json!({ "name": name, "size": bytes.len() })),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{created}");
    let file_id = created["file_id"].as_str().unwrap().to_owned();

    let put_req = user
        .builder(
            Method::PUT,
            &format!("/api/v1/projects/{project_id}/files/{file_id}/pieces/0"),
        )
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header("x-piece-sha256", sha256(bytes))
        .body(Body::from(Bytes::copy_from_slice(bytes)))
        .unwrap();
    let (st, body) = user.send(put_req).await;
    assert_eq!(st, StatusCode::NO_CONTENT, "{body}");
    file_id
}

async fn wait_discovered(user: &User, project_id: Uuid, source_id: Uuid) {
    timeout(PATIENCE, async {
        loop {
            let (st, src) = user
                .req(
                    Method::GET,
                    &format!("/api/v1/projects/{project_id}/sources/{source_id}"),
                    None,
                )
                .await;
            assert_eq!(st, StatusCode::OK, "{src}");
            match src["discovery_status"].as_str().unwrap() {
                "succeeded" => return,
                "failed" => panic!("discovery failed: {src}"),
                _ => tokio::time::sleep(Duration::from_millis(25)).await,
            }
        }
    })
    .await
    .expect("discovery finishes");
}

#[sqlx::test]
async fn sqlite_upload_replace_and_import_files_work_end_to_end(db: PgPool) {
    let server = start(db.clone()).await;
    let owner = Owner::new(&server).await;
    let (runner_id, code) = owner.create().await;
    let folder = TestFolder::new();
    let import_dir = folder.join("import_mount");
    // Start with missing import_dir to verify missing folder response!
    let _runner = start_sqlite_runner(&server, &folder, import_dir.clone(), &code).await;
    known(&server.state, runner_id).await;

    let user = User {
        token: owner.token.clone(),
        app: app::router(server.state.clone()),
        origin: server.state.config.public_origin.clone(),
    };

    let (_, proj) = user
        .req(
            Method::POST,
            "/api/v1/projects",
            Some(json!({ "name": "SQLite" })),
        )
        .await;
    let project_id: Uuid = proj["id"].as_str().unwrap().parse().unwrap();
    sqlx::query("UPDATE projects SET runner_id = $1 WHERE id = $2")
        .bind(runner_id)
        .bind(project_id)
        .execute(&db)
        .await
        .unwrap();

    // 1. Connectors endpoint lists sqlite
    let (st, connectors) = user
        .req(
            Method::GET,
            &format!("/api/v1/projects/{project_id}/connectors"),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        connectors
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["kind"] == "sqlite")
    );

    // 2. Missing /data/import gives empty list + clear text
    let (st, missing_list) = user
        .req(
            Method::GET,
            &format!("/api/v1/projects/{project_id}/import-files"),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{missing_list}");
    assert_eq!(missing_list["folder_missing"], true);
    assert_eq!(missing_list["truncated"], false);
    assert_eq!(missing_list["files"], json!([]));
    assert!(
        missing_list["message"]
            .as_str()
            .unwrap()
            .contains("/data/import")
    );

    // Stranger gets 404 on import-files
    let stranger_token = Uuid::now_v7().to_string();
    support::accounts::sign_in(&db, &stranger_token).await;
    let stranger = User {
        token: stranger_token,
        app: app::router(server.state.clone()),
        origin: server.state.config.public_origin.clone(),
    };
    let (st, _) = stranger
        .req(
            Method::GET,
            &format!("/api/v1/projects/{project_id}/import-files"),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // 3. Populate import_dir and verify listing + creating source directly on fresh project
    fs::create_dir_all(&import_dir).unwrap();
    fs::write(import_dir.join("local.db"), sqlite_bytes_v1()).unwrap();
    fs::write(import_dir.join("ignore.txt"), b"hello").unwrap();

    let (st, populated) = user
        .req(
            Method::GET,
            &format!("/api/v1/projects/{project_id}/import-files"),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{populated}");
    assert_eq!(populated["folder_missing"], false);
    assert_eq!(populated["truncated"], false);
    assert_eq!(populated["files"].as_array().unwrap().len(), 1);
    assert_eq!(populated["files"][0]["path"], "local.db");

    let (st, import_src) = user
        .req(
            Method::POST,
            &format!("/api/v1/projects/{project_id}/sources"),
            Some(json!({
                "name": "Local Import DB",
                "kind": "sqlite",
                "config": { "path": "local.db" },
            })),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{import_src}");
    let import_src_id: Uuid = import_src["id"].as_str().unwrap().parse().unwrap();
    wait_discovered(&user, project_id, import_src_id).await;

    let (_, import_tables) = user
        .req(
            Method::GET,
            &format!("/api/v1/projects/{project_id}/sources/{import_src_id}/tables"),
            None,
        )
        .await;
    assert_eq!(import_tables.as_array().unwrap().len(), 2);

    // 4. Upload .sqlite via #21, reject /files/{id}/preview with unsupported_format, create source, replace & delete
    let f1 = upload_sqlite(&user, project_id, "store.sqlite", &sqlite_bytes_v1()).await;
    let (st, prev_err) = user
        .req(
            Method::POST,
            &format!("/api/v1/projects/{project_id}/files/{f1}/preview"),
            Some(json!({})),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(prev_err["code"], "unsupported_format");

    let (st, test_res) = user
        .req(
            Method::POST,
            &format!("/api/v1/projects/{project_id}/sources/test"),
            Some(json!({ "kind": "sqlite", "config": { "file_id": f1 } })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(test_res["ok"], true);

    let (st, up_src) = user
        .req(
            Method::POST,
            &format!("/api/v1/projects/{project_id}/sources"),
            Some(json!({
                "name": "Uploaded DB",
                "kind": "sqlite",
                "config": { "file_id": f1 },
            })),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{up_src}");
    let up_src_id: Uuid = up_src["id"].as_str().unwrap().parse().unwrap();
    wait_discovered(&user, project_id, up_src_id).await;

    // Add description to orders.amount
    let (_, tables) = user
        .req(
            Method::GET,
            &format!("/api/v1/projects/{project_id}/sources/{up_src_id}/tables"),
            None,
        )
        .await;
    let orders_id = tables
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "orders")
        .unwrap()["id"]
        .as_str()
        .unwrap();
    let (_, cols) = user
        .req(
            Method::GET,
            &format!(
                "/api/v1/projects/{project_id}/sources/{up_src_id}/tables/{orders_id}/columns"
            ),
            None,
        )
        .await;
    let amount_id = cols
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "amount")
        .unwrap()["id"]
        .as_str()
        .unwrap();
    let (st, _) = user
        .req(
            Method::PATCH,
            &format!("/api/v1/projects/{project_id}/sources/{up_src_id}/columns/{amount_id}"),
            Some(json!({ "description": "Order total" })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);

    // Replace with f2, refresh, verify description preserved and f1 deleted
    let f2 = upload_sqlite(&user, project_id, "store_v2.db", &sqlite_bytes_v2()).await;
    let (st, _) = user
        .req(
            Method::PATCH,
            &format!("/api/v1/projects/{project_id}/sources/{up_src_id}"),
            Some(json!({ "config": { "file_id": f2 } })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = user
        .req(
            Method::POST,
            &format!("/api/v1/projects/{project_id}/sources/{up_src_id}/refresh"),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::ACCEPTED);
    wait_discovered(&user, project_id, up_src_id).await;

    let (_, cols_v2) = user
        .req(
            Method::GET,
            &format!(
                "/api/v1/projects/{project_id}/sources/{up_src_id}/tables/{orders_id}/columns"
            ),
            None,
        )
        .await;
    let amount_v2 = cols_v2
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "amount")
        .unwrap();
    assert_eq!(amount_v2["user_description"], "Order total");
    assert!(
        cols_v2
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["name"] == "note")
    );

    // f1 was released
    let (st, _) = user
        .req(
            Method::GET,
            &format!("/api/v1/projects/{project_id}/files/{f1}"),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // Deleting source releases f2
    let (st, _) = user
        .req(
            Method::DELETE,
            &format!("/api/v1/projects/{project_id}/sources/{up_src_id}"),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    timeout(PATIENCE, async {
        loop {
            let (st, _) = user
                .req(
                    Method::GET,
                    &format!("/api/v1/projects/{project_id}/files/{f2}"),
                    None,
                )
                .await;
            if st == StatusCode::NOT_FOUND {
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("f2 released on source delete");
}
