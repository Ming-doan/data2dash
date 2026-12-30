//! A logged in user with a project and a runner that reads files. Not every test file uses every
//! helper.
#![allow(dead_code)]

use std::{sync::Arc, time::Duration};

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
    connectors::{ConnectorRegistry, file, source_secrets::SourceSecrets},
    credentials::StoredCredentials,
    features::{self, FeatureContext},
    files::Files,
    identity::IdentityFiles,
    layout::DataLayout,
    projects::ProjectRegistry,
    secrets::SecretStore,
};
use data2dash_server::app;
use rustls::RootCertStore;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use tokio::{sync::watch, time::timeout};
use tokio_util::sync::{CancellationToken, DropGuard};
use uuid::Uuid;

use crate::{
    runner_support::{
        TestServer, known,
        pairing::{Owner, start},
    },
    support::{self, folder::TestFolder},
};

pub const PIECE: usize = 8 * 1024 * 1024;
/// A debug build of the worker takes its time with large files.
const PATIENCE: Duration = Duration::from_secs(300);

pub fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[derive(Clone)]
pub struct User {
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

    pub async fn request(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut builder = self.builder(method, path);
        let body = match body {
            Some(value) => {
                builder = builder.header(header::CONTENT_TYPE, "application/json");
                Body::from(value.to_string())
            }
            None => Body::empty(),
        };
        self.send(builder.body(body).unwrap()).await
    }
}

async fn run_runner(server: &TestServer, folder: &TestFolder, code: &PairingCode) -> DropGuard {
    let address = ServerAddress::parse(&format!("http://{}", server.address)).unwrap();
    let layout = DataLayout::init(folder, None).unwrap();
    let identity_files = IdentityFiles::open(layout.root()).unwrap();
    let code = code.to_string();
    let credentials = StoredCredentials::load(&address, identity_files, Some(&code)).unwrap();
    let secrets = Arc::new(SecretStore::open(&layout.secrets_dir()).unwrap());
    let projects = Arc::new(ProjectRegistry::open(&layout, None).unwrap());
    let files = Files::for_tests(&layout, &projects);
    let mut connectors = ConnectorRegistry::new();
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
    let client = Client::new(address, network, credentials, handlers);
    let stop = CancellationToken::new();
    let (sender, mut status) = watch::channel(Status::Connecting);
    tokio::spawn(client.run(sender, stop.clone()));
    timeout(
        PATIENCE,
        status.wait_for(|s| matches!(s, Status::Online(_))),
    )
    .await
    .expect("the runner connects")
    .unwrap();
    stop.drop_guard()
}

pub struct Setup {
    pub server: TestServer,
    pub user: User,
    pub project_id: Uuid,
    db: PgPool,
    _folder: TestFolder,
    _runner: DropGuard,
}

impl Setup {
    pub async fn new(db: PgPool) -> Self {
        let server = start(db.clone()).await;
        let owner = Owner::new(&server).await;
        let (runner_id, code) = owner.create().await;
        let folder = TestFolder::new();
        let runner = run_runner(&server, &folder, &code).await;
        known(&server.state, runner_id).await;
        let user = User {
            token: owner.token.clone(),
            app: app::router(server.state.clone()),
            origin: server.state.config.public_origin.clone(),
        };
        let mut setup = Self {
            server,
            user,
            project_id: Uuid::nil(),
            db,
            _folder: folder,
            _runner: runner,
        };
        setup.project_id = setup.new_project("Project", runner_id).await;
        setup
    }

    async fn new_project(&self, name: &str, runner_id: Uuid) -> Uuid {
        let body = Some(json!({ "name": name }));
        let (status, body) = self.request(Method::POST, "/api/v1/projects", body).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let id: Uuid = body["id"].as_str().unwrap().parse().unwrap();
        sqlx::query("UPDATE projects SET runner_id = $1 WHERE id = $2")
            .bind(runner_id)
            .bind(id)
            .execute(&self.db)
            .await
            .unwrap();
        id
    }

    /// Another project of the same user, on the same runner.
    pub async fn other_project(&self) -> Uuid {
        let runner_id: Uuid = sqlx::query_scalar("SELECT runner_id FROM projects WHERE id = $1")
            .bind(self.project_id)
            .fetch_one(&self.db)
            .await
            .unwrap();
        self.new_project("Other", runner_id).await
    }

    pub async fn stranger(&self) -> User {
        let token = Uuid::now_v7().to_string();
        support::accounts::sign_in(&self.db, &token).await;
        User {
            token,
            ..self.user.clone()
        }
    }

    pub async fn request(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        self.user.request(method, path, body).await
    }

    pub fn files_path(&self, file_id: &str) -> String {
        format!("/api/v1/projects/{}/files/{file_id}", self.project_id)
    }

    pub async fn create_file(&self, name: &str, size: usize) -> Value {
        let path = format!("/api/v1/projects/{}/files", self.project_id);
        let body = Some(json!({ "name": name, "size": size }));
        let (status, body) = self.request(Method::POST, &path, body).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body
    }

    async fn put_body(
        &self,
        file_id: &str,
        index: usize,
        body: Body,
        checksum: &str,
    ) -> (StatusCode, Value) {
        let path = format!("{}/pieces/{index}", self.files_path(file_id));
        let request = self
            .user
            .builder(Method::PUT, &path)
            .header(header::CONTENT_TYPE, "application/octet-stream")
            .header("x-piece-sha256", checksum)
            .body(body)
            .unwrap();
        self.user.send(request).await
    }

    pub async fn put_with(
        &self,
        file_id: &str,
        index: usize,
        bytes: Bytes,
        checksum: &str,
    ) -> (StatusCode, Value) {
        self.put_body(file_id, index, Body::from(bytes), checksum)
            .await
    }

    pub async fn put(&self, file_id: &str, index: usize, bytes: &[u8]) -> (StatusCode, Value) {
        self.put_with(
            file_id,
            index,
            Bytes::copy_from_slice(bytes),
            &sha256(bytes),
        )
        .await
    }

    /// Sends half of a piece, and then the connection breaks.
    pub async fn put_cut(&self, file_id: &str, index: usize, bytes: &[u8]) -> (StatusCode, Value) {
        let half = Bytes::copy_from_slice(&bytes[..bytes.len() / 2]);
        let parts = [Ok(half), Err(std::io::Error::other("cut"))];
        let body = Body::from_stream(futures_util::stream::iter(parts));
        self.put_body(file_id, index, body, &sha256(bytes)).await
    }

    pub async fn upload(&self, name: &str, bytes: &[u8]) -> String {
        let file = self.create_file(name, bytes.len()).await;
        let file_id = file["file_id"].as_str().unwrap().to_owned();
        for (index, piece) in bytes.chunks(PIECE).enumerate() {
            let (status, body) = self.put(&file_id, index, piece).await;
            assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
        }
        file_id
    }

    pub async fn file(&self, file_id: &str) -> Value {
        let (status, body) = self
            .request(Method::GET, &self.files_path(file_id), None)
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body
    }

    /// Starts a preview or an import and waits for its end.
    pub async fn read(&self, file_id: &str, what: &str, body: Value) -> Value {
        let path = format!("{}/{what}", self.files_path(file_id));
        let (status, body) = self.request(Method::POST, &path, Some(body)).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{body}");
        timeout(PATIENCE, async {
            loop {
                let file = self.file(file_id).await;
                let status = file["status"].as_str().unwrap().to_owned();
                if status != "previewing" && status != "importing" {
                    return file;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("the worker ends")
    }

    pub async fn imported(&self, name: &str, bytes: &[u8]) -> String {
        let file_id = self.upload(name, bytes).await;
        let file = self.read(&file_id, "import", json!({})).await;
        assert_eq!(file["status"], "ready", "{file}");
        file_id
    }

    fn source_path(&self, source: Uuid) -> String {
        format!("/api/v1/projects/{}/sources/{source}", self.project_id)
    }

    pub async fn source(&self, source: Uuid) -> Value {
        let (status, body) = self
            .request(Method::GET, &self.source_path(source), None)
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body
    }

    async fn discovered(&self, source: Uuid) {
        timeout(PATIENCE, async {
            loop {
                let body = self.source(source).await;
                match body["discovery_status"].as_str().unwrap() {
                    "succeeded" => return,
                    "failed" => panic!("discovery failed: {body}"),
                    _ => tokio::time::sleep(Duration::from_millis(50)).await,
                }
            }
        })
        .await
        .expect("discovery ends");
    }

    pub async fn create_source(&self, kind: &str, file_id: &str) -> Uuid {
        let path = format!("/api/v1/projects/{}/sources", self.project_id);
        let body = json!({ "name": "Orders", "kind": kind, "config": { "file_id": file_id } });
        let (status, body) = self.request(Method::POST, &path, Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let source = body["id"].as_str().unwrap().parse().unwrap();
        self.discovered(source).await;
        source
    }

    pub async fn use_file(&self, source: Uuid, file_id: &str) -> (StatusCode, Value) {
        let body = json!({ "config": { "file_id": file_id } });
        self.request(Method::PATCH, &self.source_path(source), Some(body))
            .await
    }

    pub async fn refresh(&self, source: Uuid) {
        let path = format!("{}/refresh", self.source_path(source));
        let (status, body) = self.request(Method::POST, &path, None).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{body}");
        self.discovered(source).await;
    }

    pub async fn table(&self, source: Uuid) -> Value {
        let path = format!("{}/tables", self.source_path(source));
        let (status, body) = self.request(Method::GET, &path, None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body[0].clone()
    }

    async fn column_of(&self, source: Uuid, name: &str) -> Value {
        let table = self.table(source).await;
        let path = format!(
            "{}/tables/{}/columns",
            self.source_path(source),
            table["id"].as_str().unwrap()
        );
        let (status, body) = self.request(Method::GET, &path, None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body.as_array()
            .unwrap()
            .iter()
            .find(|column| column["name"] == name)
            .unwrap_or_else(|| panic!("no column {name}: {body}"))
            .clone()
    }

    pub async fn column(&self, source: Uuid, name: &str) -> Uuid {
        let column = self.column_of(source, name).await;
        column["id"].as_str().unwrap().parse().unwrap()
    }

    pub async fn description(&self, source: Uuid, name: &str) -> Value {
        self.column_of(source, name).await["user_description"].clone()
    }

    pub async fn describe(&self, source: Uuid, column: Uuid, description: &str) {
        let path = format!("{}/columns/{column}", self.source_path(source));
        let body = Some(json!({ "description": description }));
        let (status, body) = self.request(Method::PATCH, &path, body).await;
        assert!(status.is_success(), "{status} {body}");
    }

    pub async fn delete_source(&self, source: Uuid) {
        let (status, body) = self
            .request(Method::DELETE, &self.source_path(source), None)
            .await;
        assert!(status.is_success(), "{status} {body}");
    }

    pub async fn until_gone(&self, file_id: &str) {
        timeout(PATIENCE, async {
            while self
                .request(Method::GET, &self.files_path(file_id), None)
                .await
                .0
                != StatusCode::NOT_FOUND
            {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("the file is removed");
    }
}
