//! A project with its runner, and a catalog written without one, for the tests of the rows.
//! Not every test file uses every helper.
#![allow(dead_code)]

use std::sync::Arc;

use axum::{
    Router,
    body::Body,
    http::{Method, Request, StatusCode, header},
};
use data2dash_protocol::{
    Bytes, Failure, Handlers, Incoming,
    identity::PairingCode,
    preview::{PreviewRows, PreviewRowsAnswer},
};
use data2dash_runner::{
    agents::{Agents, Chats, TurnLimits},
    client::{Client, Status},
    connect::{Network, ProxySettings, ServerAddress, Trust},
    connectors::{ConnectorRegistry, memory::MemoryConnector, source_secrets::SourceSecrets},
    credentials::StoredCredentials,
    features::FeatureContext,
    files::Files,
    identity::IdentityFiles,
    layout::DataLayout,
    projects::ProjectRegistry,
    secrets::SecretStore,
};
use data2dash_server::app;
use rustls::RootCertStore;
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::{
    sync::{Notify, watch},
    time::timeout,
};
use tokio_util::sync::{CancellationToken, DropGuard};
use uuid::Uuid;

use crate::{
    runner_support::{
        self, FAST, PATIENCE, TestServer,
        pairing::{Owner, start},
    },
    support::{self, folder::TestFolder},
};

pub struct User {
    pub token: String,
    pub app: Router,
    pub origin: String,
}

impl User {
    pub fn with_token(server: &TestServer, token: String) -> Self {
        Self {
            token,
            app: app::router(server.state.clone()),
            origin: server.state.config.public_origin.clone(),
        }
    }

    pub async fn new(server: &TestServer) -> (Self, Uuid) {
        let token = Uuid::now_v7().to_string();
        let id = support::accounts::sign_in(&server.state.db, &token).await;
        (Self::with_token(server, token), id)
    }

    pub async fn request(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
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
        let parsed = serde_json::from_str(&text).unwrap_or(Value::Null);
        (status, parsed)
    }

    pub async fn get(&self, path: &str) -> (StatusCode, Value) {
        self.request(Method::GET, path, None).await
    }
}

/// An owner with a project and its runner, which is paired but not yet running.
pub struct Setup {
    pub server: TestServer,
    pub owner: User,
    pub project_id: Uuid,
    pub runner_id: Uuid,
    pub code: PairingCode,
}

pub async fn setup(db: PgPool) -> Setup {
    let server = start(db.clone()).await;
    let account = Owner::new(&server).await;
    let (runner_id, code) = account.create().await;
    let owner = User::with_token(&server, account.token.clone());
    let project_id = create_project(&owner, &db, runner_id).await;
    Setup {
        server,
        owner,
        project_id,
        runner_id,
        code,
    }
}

pub async fn create_project(owner: &User, db: &PgPool, runner_id: Uuid) -> Uuid {
    let (status, body) = owner
        .request(
            Method::POST,
            "/api/v1/projects",
            Some(json!({ "name": "Analytics" })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let project_id: Uuid = body["id"].as_str().unwrap().parse().unwrap();
    sqlx::query("UPDATE projects SET runner_id = $1 WHERE id = $2")
        .bind(runner_id)
        .bind(project_id)
        .execute(db)
        .await
        .unwrap();
    project_id
}

pub struct Catalog {
    pub source_id: Uuid,
    pub schema_id: Uuid,
}

impl Setup {
    pub fn db(&self) -> &PgPool {
        &self.server.state.db
    }

    /// A source with its catalog, written directly, so that no runner is needed to read it.
    pub async fn source(&self, project_id: Uuid, kind: &str, name: &str) -> Catalog {
        let source_id = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO sources (id, project_id, runner_id, name, kind, discovery_status)
             VALUES ($1, $2, $3, $4, $5, 'succeeded')",
        )
        .bind(source_id)
        .bind(project_id)
        .bind(self.runner_id)
        .bind(name)
        .bind(kind)
        .execute(self.db())
        .await
        .unwrap();
        let schema_id = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO catalog_schemas (id, source_id, database_name, schema_name)
             VALUES ($1, $2, 'memory', 'public')",
        )
        .bind(schema_id)
        .bind(source_id)
        .execute(self.db())
        .await
        .unwrap();
        Catalog {
            source_id,
            schema_id,
        }
    }

    /// A table with the columns `id`, which has an index, and `label`, which has none.
    pub async fn table(&self, catalog: &Catalog, name: &str) -> (Uuid, Uuid, Uuid) {
        let table_id = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO catalog_tables (id, source_id, schema_id, name, kind)
             VALUES ($1, $2, $3, $4, 'table')",
        )
        .bind(table_id)
        .bind(catalog.source_id)
        .bind(catalog.schema_id)
        .bind(name)
        .execute(self.db())
        .await
        .unwrap();
        let (id, label) = (Uuid::now_v7(), Uuid::now_v7());
        for (column_id, column, position, indexed) in
            [(id, "id", 1, true), (label, "label", 2, false)]
        {
            sqlx::query(
                "INSERT INTO catalog_columns (id, table_id, name, ordinal_position, data_type,
                     canonical_type, nullable, is_primary_key, is_indexed)
                 VALUES ($1, $2, $3, $4, 'bigint', 'int64', false, $5, $5)",
            )
            .bind(column_id)
            .bind(table_id)
            .bind(column)
            .bind(position)
            .bind(indexed)
            .execute(self.db())
            .await
            .unwrap();
        }
        (table_id, id, label)
    }

    pub async fn member(&self, role: &str) -> User {
        let (user, user_id) = User::new(&self.server).await;
        sqlx::query(
            "INSERT INTO project_members (id, project_id, user_id, role) VALUES ($1, $2, $3, $4)",
        )
        .bind(Uuid::now_v7())
        .bind(self.project_id)
        .bind(user_id)
        .bind(role)
        .execute(self.db())
        .await
        .unwrap();
        user
    }
}

pub fn rows_path(project_id: Uuid, source_id: Uuid, table_id: Uuid) -> String {
    format!("/api/v1/projects/{project_id}/sources/{source_id}/tables/{table_id}/rows")
}

pub struct RunningRunner {
    _stop: DropGuard,
}

pub async fn start_runner(
    setup: &Setup,
    folder: &TestFolder,
    handlers: impl FnOnce(FeatureContext) -> Handlers,
) -> RunningRunner {
    let address = ServerAddress::parse(&format!("http://{}", setup.server.address)).unwrap();
    let layout = DataLayout::init(folder, None).unwrap();
    let files = IdentityFiles::open(layout.root()).unwrap();
    let code = setup.code.to_string();
    let credentials = StoredCredentials::load(&address, files, Some(&code)).unwrap();
    let identity = credentials.identity_arc();
    let secrets = Arc::new(SecretStore::open(&layout.secrets_dir()).unwrap());
    let projects = Arc::new(ProjectRegistry::open(&layout, None).unwrap());
    let mut registry = ConnectorRegistry::new();
    registry.register(Arc::new(MemoryConnector::new()));
    let files = Files::for_tests(&layout, &projects);
    let chats = Chats::open(&layout).unwrap();
    let agents = Agents::new(layout.clone(), chats, TurnLimits::default(), Vec::new());
    let handlers = handlers(FeatureContext {
        identity,
        source_secrets: Arc::new(SourceSecrets::new(secrets)),
        projects,
        connectors: Arc::new(registry),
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
    let (sender, mut status) = watch::channel(Status::Connecting);
    tokio::spawn(client.run(sender, stop.clone()));
    timeout(
        PATIENCE,
        status.wait_for(|s| matches!(s, Status::Online(_))),
    )
    .await
    .expect("the runner connects")
    .unwrap();
    runner_support::known(&setup.server.state, setup.runner_id).await;
    RunningRunner {
        _stop: stop.drop_guard(),
    }
}

/// A runner that answers what the name of the table says: `fail:<code>` fails with that code,
/// `wait` never answers, and every other table has one row that holds the request.
pub fn scripted(started: Arc<Notify>) -> Handlers {
    Handlers::new().on(
        move |request: PreviewRows, incoming: Incoming<PreviewRows>| {
            let started = started.clone();
            async move {
                if let Some(code) = request.table_name.strip_prefix("fail:") {
                    return Err(Failure::new(code, "value-in-an-error-4711"));
                }
                if request.table_name == "wait" {
                    started.notify_one();
                    incoming.stop().cancelled().await;
                }
                let sort = request.sort.map(|sort| (sort.column, sort.descending));
                let page = json!({
                    "columns": [],
                    "rows": [[sort, request.cursor, request.database_name, request.schema_name]],
                    "cut": [],
                    "next": null,
                    "offset_limit_reached": false,
                    "total_rows_estimate": null,
                });
                let bytes = Bytes::from(page.to_string().into_bytes());
                incoming
                    .send(bytes)
                    .await
                    .map_err(|_| Failure::new("cancelled", "the server is gone"))?;
                Ok(PreviewRowsAnswer {})
            }
        },
    )
}
