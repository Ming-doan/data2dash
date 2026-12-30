mod runner_support;
mod support;

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use axum::{
    Router,
    body::Body,
    http::{Method, Request, StatusCode, header},
};
use base64::{Engine as _, prelude::BASE64_STANDARD};
use data2dash_protocol::{
    Failure, Handlers,
    identity::{Base64, PairingCode, PublicKeys},
    sources::{
        CheckSourceConfig, CheckSourceConfigAnswer, DeleteSourceSecret, DeleteSourceSecretAnswer,
        DiscoverSource, DiscoverSummary, PutSourceSecret, PutSourceSecretAnswer, secret_aad,
    },
};
use data2dash_runner::{
    agents::{Agents, Chats, TurnLimits},
    client::{Client, Status},
    connect::{Network, ProxySettings, ServerAddress, Trust},
    connectors::{
        Connector, ConnectorRegistry, SecretMap,
        memory::MemoryConnector,
        source_secrets::{SecretBinding, SourceSecrets},
    },
    credentials::StoredCredentials,
    features::{self, FeatureContext},
    files::Files,
    identity::IdentityFiles,
    layout::DataLayout,
    projects::ProjectRegistry,
    secrets::SecretStore,
};
use data2dash_server::app;
use hpke::{
    Deserializable, OpModeS, Serializable, aead::AesGcm256, kdf::HkdfSha256, kem::X25519HkdfSha256,
    single_shot_seal,
};
use runner_support::{
    FAST, PATIENCE, TestServer,
    browser::{self, next_event},
    pairing::{Owner, start},
};
use rustls::RootCertStore;
use serde_json::{Map, Value, json};
use sqlx::PgPool;
use tokio::{
    sync::{Notify, watch},
    time::timeout,
};
use tokio_util::sync::{CancellationToken, DropGuard};
use uuid::Uuid;

use support::folder::TestFolder;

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

struct RunningConnectorRunner {
    status: watch::Receiver<Status>,
    secrets: Arc<SecretStore>,
    memory: Arc<MemoryConnector>,
    keys: PublicKeys,
    _stop: DropGuard,
}

async fn start_connector_runner(
    server: &TestServer,
    folder: &TestFolder,
    pairing_code: Option<&PairingCode>,
) -> RunningConnectorRunner {
    start_runner_with(server, folder, pairing_code, features::handlers).await
}

/// A runner that answers in its own way.
async fn start_runner_with(
    server: &TestServer,
    folder: &TestFolder,
    pairing_code: Option<&PairingCode>,
    handlers: impl FnOnce(FeatureContext) -> Handlers,
) -> RunningConnectorRunner {
    let address = ServerAddress::parse(&format!("http://{}", server.address)).unwrap();
    let layout = DataLayout::init(folder, None).unwrap();
    let files = IdentityFiles::open(layout.root()).unwrap();
    let code_str = pairing_code.map(ToString::to_string);
    let credentials = StoredCredentials::load(&address, files, code_str.as_deref()).unwrap();
    let keys = *credentials.identity().public();
    let identity = credentials.identity_arc();
    let secrets = Arc::new(SecretStore::open(&layout.secrets_dir()).unwrap());
    let projects = Arc::new(ProjectRegistry::open(&layout, None).unwrap());
    let memory = Arc::new(MemoryConnector::new());
    let mut registry = ConnectorRegistry::new();
    registry.register(memory.clone());
    let files = Files::for_tests(&layout, &projects);

    let handlers = handlers(FeatureContext {
        identity,
        source_secrets: Arc::new(SourceSecrets::new(secrets.clone())),
        projects,
        connectors: Arc::new(registry),
        files,
        agents: agents(&layout),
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

    RunningConnectorRunner {
        status: rx,
        secrets,
        memory,
        keys,
        _stop: stop.drop_guard(),
    }
}

fn seal_secret(keys: &PublicKeys, project_id: Uuid, config: &Value, password: &str) -> Value {
    let pk = <X25519HkdfSha256 as hpke::Kem>::PublicKey::from_bytes(&keys.sealing_key.0).unwrap();
    let aad = secret_aad(keys, project_id, "memory");
    let destination: Map<String, Value> = ["host", "port", "tls_mode"]
        .into_iter()
        .filter_map(|key| Some((key.to_owned(), config.get(key)?.clone())))
        .collect();
    let content = json!({ "secrets": { "password": password }, "destination": destination });
    let plaintext = serde_json::to_vec(&content).unwrap();
    let (enc, ct) = single_shot_seal::<AesGcm256, HkdfSha256, X25519HkdfSha256>(
        &OpModeS::Base,
        &pk,
        data2dash_protocol::sources::HPKE_INFO,
        &plaintext,
        &aad,
    )
    .unwrap();
    json!({
        "version": 1,
        "enc": Base64(enc.to_bytes().into()).encode(),
        "ciphertext": BASE64_STANDARD.encode(ct),
    })
}

async fn attach_runner(db: &PgPool, project_id: Uuid, runner_id: Uuid) {
    sqlx::query("UPDATE projects SET runner_id = $1 WHERE id = $2")
        .bind(runner_id)
        .bind(project_id)
        .execute(db)
        .await
        .unwrap();
}

async fn wait_discovery(
    user: &UserClient,
    project_id: Uuid,
    source_id: Uuid,
    expected: &str,
) -> Value {
    timeout(PATIENCE, async {
        loop {
            let (status, body) = user
                .req(
                    Method::GET,
                    &format!("/api/v1/projects/{project_id}/sources/{source_id}"),
                    None,
                )
                .await;
            assert_eq!(status, StatusCode::OK, "{body}");
            if body["discovery_status"] == expected {
                return body;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("discovery finishes promptly")
}

#[sqlx::test]
async fn source_crud_edit_test_and_owner_only_isolation(db: PgPool) {
    let server = start(db.clone()).await;
    let owner = Owner::new(&server).await;
    let (runner_id, code) = owner.create().await;
    let folder = TestFolder::new();
    let runner = start_connector_runner(&server, &folder, Some(&code)).await;
    runner_support::known(&server.state, runner_id).await;

    let user = UserClient {
        token: owner.token.clone(),
        app: app::router(server.state.clone()),
        origin: server.state.config.public_origin.clone(),
    };
    let project_id = user.create_project("Analytics").await;

    // Without runner attached -> project_no_runner.
    let (status, body) = user
        .req(
            Method::GET,
            &format!("/api/v1/projects/{project_id}/connectors"),
            None,
        )
        .await;
    assert_eq!(
        (status.as_u16(), body["code"].as_str()),
        (400, Some("project_no_runner"))
    );

    attach_runner(&db, project_id, runner_id).await;

    // Connectors list works.
    let (status, connectors) = user
        .req(
            Method::GET,
            &format!("/api/v1/projects/{project_id}/connectors"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(connectors[0]["kind"], "memory");

    // Transient test: bad password fails without echoing password.
    let bad_sealed = seal_secret(&runner.keys, project_id, &json!({}), "wrong-secret-needle");
    let (status, test_bad) = user
        .req(
            Method::POST,
            &format!("/api/v1/projects/{project_id}/sources/test"),
            Some(json!({
                "kind": "memory",
                "config": { "expected_password": "real-password-1" },
                "sealed_secret": bad_sealed,
            })),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(test_bad["ok"], false);
    assert_eq!(test_bad["error"]["code"], "authentication_failed");
    assert!(!test_bad.to_string().contains("wrong-secret-needle"));

    // Transient test: right password + write warning succeeds.
    let good_sealed = seal_secret(&runner.keys, project_id, &json!({}), "real-password-1");
    let (status, test_ok) = user
        .req(
            Method::POST,
            &format!("/api/v1/projects/{project_id}/sources/test"),
            Some(json!({
                "kind": "memory",
                "config": { "expected_password": "real-password-1", "emit_write_warning": true },
                "sealed_secret": good_sealed,
            })),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(test_ok["ok"], true);
    assert_eq!(test_ok["warnings"][0]["code"], "write_rights");

    // Secret field placed in config is rejected.
    let (status, err_body) = user
        .req(
            Method::POST,
            &format!("/api/v1/projects/{project_id}/sources"),
            Some(json!({
                "name": "Bad",
                "kind": "memory",
                "config": { "password": "plaintext-in-config" },
            })),
        )
        .await;
    assert_eq!(
        (status.as_u16(), err_body["code"].as_str()),
        (400, Some("source_config_invalid"))
    );

    // Create source.
    let (status, created) = user
        .req(
            Method::POST,
            &format!("/api/v1/projects/{project_id}/sources"),
            Some(json!({
                "name": "  Primary Warehouse  ",
                "kind": "memory",
                "config": { "expected_password": "real-password-1", "host": "db.example.com" },
                "sealed_secret": seal_secret(&runner.keys, project_id, &json!({ "host": "db.example.com" }), "real-password-1"),
            })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    assert_eq!(created["name"], "Primary Warehouse");
    let source_id: Uuid = created["id"].as_str().unwrap().parse().unwrap();
    wait_discovery(&user, project_id, source_id, "succeeded").await;

    // Duplicate name rejected with 409 source_name_taken.
    let (status, dup_err) = user
        .req(
            Method::POST,
            &format!("/api/v1/projects/{project_id}/sources"),
            Some(json!({
                "name": "Primary Warehouse",
                "kind": "memory",
                "config": {},
            })),
        )
        .await;
    assert_eq!(
        (status.as_u16(), dup_err["code"].as_str()),
        (409, Some("source_name_taken"))
    );

    // Another host needs the password again, also for a test. Nothing changes.
    let other_host = json!({ "expected_password": "real-password-1", "host": "db2.example.com" });
    let path = format!("/api/v1/projects/{project_id}/sources/{source_id}");
    for (method, path) in [
        (Method::PATCH, path.clone()),
        (Method::POST, format!("{path}/test")),
    ] {
        let (status, refused) = user
            .req(method, &path, Some(json!({ "config": other_host })))
            .await;
        assert_eq!(
            (status.as_u16(), refused["code"].as_str()),
            (400, Some("source_secret_required"))
        );
    }
    let (_, unchanged) = user.req(Method::GET, &path, None).await;
    assert_eq!(unchanged["config"]["host"], "db.example.com");

    // An unknown field could hold a password, so it is not stored.
    let (status, refused) = user
        .req(
            Method::PATCH,
            &path,
            Some(json!({ "config": { "host": "db.example.com", "pwd": "x" } })),
        )
        .await;
    assert_eq!(
        (status.as_u16(), refused["code"].as_str()),
        (400, Some("source_config_invalid"))
    );

    // Edit the name and other settings without the password.
    let (status, patched) = user
        .req(
            Method::PATCH,
            &format!("/api/v1/projects/{project_id}/sources/{source_id}"),
            Some(json!({
                "name": "Renamed Warehouse",
                "config": {
                    "expected_password": "real-password-1",
                    "host": "db.example.com",
                    "emit_write_warning": true,
                },
            })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{patched}");
    assert_eq!(patched["name"], "Renamed Warehouse");

    let (status, retest) = user
        .req(
            Method::POST,
            &format!("/api/v1/projects/{project_id}/sources/{source_id}/test"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(retest["ok"], true);

    // Move to another host with a new password.
    let (status, _) = user
        .req(
            Method::PATCH,
            &format!("/api/v1/projects/{project_id}/sources/{source_id}"),
            Some(json!({
                "config": { "expected_password": "new-password-2", "host": "db3.example.com" },
                "sealed_secret": seal_secret(&runner.keys, project_id, &json!({ "host": "db3.example.com" }), "new-password-2"),
            })),
        )
        .await;
    assert_eq!(status, StatusCode::OK);

    let (status, retest_new) = user
        .req(
            Method::POST,
            &format!("/api/v1/projects/{project_id}/sources/{source_id}/test"),
            Some(json!({})),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(retest_new["ok"], true);

    // Fetch a table and column ID for stranger 404 checks.
    let (_, tables) = user
        .req(
            Method::GET,
            &format!("/api/v1/projects/{project_id}/sources/{source_id}/tables"),
            None,
        )
        .await;
    let table_id = tables[0]["id"].as_str().unwrap();
    let (_, cols) = user
        .req(
            Method::GET,
            &format!("/api/v1/projects/{project_id}/sources/{source_id}/tables/{table_id}/columns"),
            None,
        )
        .await;
    let column_id = cols[0]["id"].as_str().unwrap();

    // Stranger gets 404 not_found on every single route.
    let stranger = UserClient::new(&server).await;
    let stranger_calls = [
        (
            Method::GET,
            format!("/api/v1/projects/{project_id}/connectors"),
            None,
        ),
        (
            Method::POST,
            format!("/api/v1/projects/{project_id}/sources/test"),
            Some(json!({ "kind": "memory", "config": {} })),
        ),
        (
            Method::GET,
            format!("/api/v1/projects/{project_id}/sources"),
            None,
        ),
        (
            Method::POST,
            format!("/api/v1/projects/{project_id}/sources"),
            Some(json!({ "name": "X", "kind": "memory", "config": {} })),
        ),
        (
            Method::GET,
            format!("/api/v1/projects/{project_id}/sources/{source_id}"),
            None,
        ),
        (
            Method::PATCH,
            format!("/api/v1/projects/{project_id}/sources/{source_id}"),
            Some(json!({ "name": "Hack" })),
        ),
        (
            Method::DELETE,
            format!("/api/v1/projects/{project_id}/sources/{source_id}"),
            None,
        ),
        (
            Method::POST,
            format!("/api/v1/projects/{project_id}/sources/{source_id}/test"),
            Some(json!({})),
        ),
        (
            Method::POST,
            format!("/api/v1/projects/{project_id}/sources/{source_id}/refresh"),
            None,
        ),
        (
            Method::GET,
            format!("/api/v1/projects/{project_id}/sources/{source_id}/schemas"),
            None,
        ),
        (
            Method::GET,
            format!("/api/v1/projects/{project_id}/sources/{source_id}/tables"),
            None,
        ),
        (
            Method::GET,
            format!("/api/v1/projects/{project_id}/sources/{source_id}/tables/{table_id}/columns"),
            None,
        ),
        (
            Method::PATCH,
            format!("/api/v1/projects/{project_id}/sources/{source_id}/tables/{table_id}"),
            Some(json!({ "description": "Hack" })),
        ),
        (
            Method::PATCH,
            format!("/api/v1/projects/{project_id}/sources/{source_id}/columns/{column_id}"),
            Some(json!({ "description": "Hack" })),
        ),
    ];
    for (method, path, body) in stranger_calls {
        let (st, resp) = stranger.req(method.clone(), &path, body).await;
        assert_eq!(
            (st.as_u16(), resp["code"].as_str()),
            (404, Some("not_found")),
            "{method} {path}"
        );
    }
}

#[sqlx::test]
async fn refresh_preserves_user_descriptions_and_ids_while_removing_dropped_items(db: PgPool) {
    let server = start(db.clone()).await;
    let owner = Owner::new(&server).await;
    let (runner_id, code) = owner.create().await;
    let folder = TestFolder::new();
    let runner = start_connector_runner(&server, &folder, Some(&code)).await;
    runner_support::known(&server.state, runner_id).await;

    let user = UserClient {
        token: owner.token.clone(),
        app: app::router(server.state.clone()),
        origin: server.state.config.public_origin.clone(),
    };
    let project_id = user.create_project("Catalog").await;
    attach_runner(&db, project_id, runner_id).await;

    let (status, created) = user
        .req(
            Method::POST,
            &format!("/api/v1/projects/{project_id}/sources"),
            Some(json!({
                "name": "Memory v1",
                "kind": "memory",
                "config": {},
            })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let source_id: Uuid = created["id"].as_str().unwrap().parse().unwrap();
    wait_discovery(&user, project_id, source_id, "succeeded").await;

    let (_, tables_v1) = user
        .req(
            Method::GET,
            &format!("/api/v1/projects/{project_id}/sources/{source_id}/tables"),
            None,
        )
        .await;
    let tables_v1 = tables_v1.as_array().unwrap();
    let orders_v1 = tables_v1.iter().find(|t| t["name"] == "orders").unwrap();
    let orders_id = orders_v1["id"].as_str().unwrap().to_owned();
    assert!(tables_v1.iter().any(|t| t["name"] == "legacy_table"));

    let (_, cols_v1) = user
        .req(
            Method::GET,
            &format!(
                "/api/v1/projects/{project_id}/sources/{source_id}/tables/{orders_id}/columns"
            ),
            None,
        )
        .await;
    let cols_v1 = cols_v1.as_array().unwrap();
    let amount_v1 = cols_v1.iter().find(|c| c["name"] == "amount").unwrap();
    let amount_id = amount_v1["id"].as_str().unwrap().to_owned();
    assert_eq!(amount_v1["data_type"], "integer");
    assert!(cols_v1.iter().any(|c| c["name"] == "legacy_note"));

    // Write user descriptions on orders table and amount column.
    let (st, tbl_patched) = user
        .req(
            Method::PATCH,
            &format!("/api/v1/projects/{project_id}/sources/{source_id}/tables/{orders_id}"),
            Some(json!({ "description": "  My custom orders description  " })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        tbl_patched["user_description"],
        "My custom orders description"
    );

    let (st, col_patched) = user
        .req(
            Method::PATCH,
            &format!("/api/v1/projects/{project_id}/sources/{source_id}/columns/{amount_id}"),
            Some(json!({ "description": "Order total in USD" })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(col_patched["user_description"], "Order total in USD");

    // Mutate schema to v2 and refresh.
    runner.memory.set_schema_version(2);
    let (st, accepted) = user
        .req(
            Method::POST,
            &format!("/api/v1/projects/{project_id}/sources/{source_id}/refresh"),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::ACCEPTED);
    assert_eq!(accepted["status"], "running");
    wait_discovery(&user, project_id, source_id, "succeeded").await;

    let (_, tables_v2) = user
        .req(
            Method::GET,
            &format!("/api/v1/projects/{project_id}/sources/{source_id}/tables"),
            None,
        )
        .await;
    let tables_v2 = tables_v2.as_array().unwrap();
    let orders_v2 = tables_v2.iter().find(|t| t["name"] == "orders").unwrap();
    assert_eq!(orders_v2["id"], orders_id);
    assert_eq!(
        orders_v2["user_description"],
        "My custom orders description"
    );
    assert_eq!(orders_v2["source_comment"], "Orders table v2");
    assert!(!tables_v2.iter().any(|t| t["name"] == "legacy_table"));
    assert!(tables_v2.iter().any(|t| t["name"] == "new_table"));

    let (_, cols_v2) = user
        .req(
            Method::GET,
            &format!(
                "/api/v1/projects/{project_id}/sources/{source_id}/tables/{orders_id}/columns"
            ),
            None,
        )
        .await;
    let cols_v2 = cols_v2.as_array().unwrap();
    let amount_v2 = cols_v2.iter().find(|c| c["name"] == "amount").unwrap();
    assert_eq!(amount_v2["id"], amount_id);
    assert_eq!(amount_v2["user_description"], "Order total in USD");
    assert_eq!(amount_v2["data_type"], "numeric(12,2)");
    assert_eq!(amount_v2["canonical_type"], "decimal");
    assert_eq!(amount_v2["source_comment"], "Amount v2");
    assert!(!cols_v2.iter().any(|c| c["name"] == "legacy_note"));
    assert!(cols_v2.iter().any(|c| c["name"] == "currency"));

    // Interrupted discovery keeps existing catalog and descriptions intact.
    drop(runner);
    timeout(PATIENCE, async {
        while server.state.runners.get(runner_id).is_some() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let (st, _) = user
        .req(
            Method::POST,
            &format!("/api/v1/projects/{project_id}/sources/{source_id}/refresh"),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);

    let (_, still_tables) = user
        .req(
            Method::GET,
            &format!("/api/v1/projects/{project_id}/sources/{source_id}/tables"),
            None,
        )
        .await;
    let orders_still = still_tables
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "orders")
        .unwrap();
    assert_eq!(
        orders_still["user_description"],
        "My custom orders description"
    );
}

#[sqlx::test]
async fn a_refresh_lists_only_the_chosen_tables(db: PgPool) {
    let server = start(db.clone()).await;
    let owner = Owner::new(&server).await;
    let (runner_id, code) = owner.create().await;
    let folder = TestFolder::new();
    let runner = start_connector_runner(&server, &folder, Some(&code)).await;
    runner_support::known(&server.state, runner_id).await;

    let user = UserClient {
        token: owner.token.clone(),
        app: app::router(server.state.clone()),
        origin: server.state.config.public_origin.clone(),
    };
    let project_id = user.create_project("Selection").await;
    attach_runner(&db, project_id, runner_id).await;

    // One source takes a single table, the other a whole schema.
    for (name, whole_schema, after_refresh) in [
        ("One table", false, vec!["orders"]),
        (
            "Whole schema",
            true,
            vec!["customers", "new_table", "orders"],
        ),
    ] {
        runner.memory.set_schema_version(1);
        let (status, created) = user
            .req(
                Method::POST,
                &format!("/api/v1/projects/{project_id}/sources"),
                Some(json!({ "name": name, "kind": "memory", "config": {} })),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let source_id: Uuid = created["id"].as_str().unwrap().parse().unwrap();
        wait_discovery(&user, project_id, source_id, "succeeded").await;
        let source = format!("/api/v1/projects/{project_id}/sources/{source_id}");
        let selection = format!("{source}/selection");

        let (status, choices) = user.req(Method::GET, &selection, None).await;
        assert_eq!(status, StatusCode::OK, "{choices}");
        let id_of = |list: &Value, name: &str| {
            list.as_array()
                .unwrap()
                .iter()
                .find(|item| item["name"] == name || item["schema_name"] == name)
                .unwrap()["id"]
                .clone()
        };
        let chosen = if whole_schema {
            json!({ "schema_ids": [id_of(&choices["schemas"], "public")] })
        } else {
            json!({ "table_ids": [id_of(&choices["tables"], "orders")] })
        };

        for wrong in [json!({}), json!({ "table_ids": [Uuid::now_v7()] })] {
            let (status, body) = user.req(Method::PUT, &selection, Some(wrong)).await;
            assert_eq!(
                (status, body["code"].as_str()),
                (StatusCode::BAD_REQUEST, Some("selection_invalid"))
            );
        }
        let (status, body) = user.req(Method::PUT, &selection, Some(chosen)).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{body}");

        runner.memory.set_schema_version(2);
        let (status, _) = user
            .req(Method::POST, &format!("{source}/refresh"), None)
            .await;
        assert_eq!(status, StatusCode::ACCEPTED);
        wait_discovery(&user, project_id, source_id, "succeeded").await;

        let (_, choices) = user.req(Method::GET, &selection, None).await;
        let listed: Vec<&str> = choices["tables"]
            .as_array()
            .unwrap()
            .iter()
            .map(|table| table["name"].as_str().unwrap())
            .collect();
        assert_eq!(listed, after_refresh, "{name}");

        sqlx::query("UPDATE sources SET discovery_status = 'running' WHERE id = $1")
            .bind(source_id)
            .execute(&db)
            .await
            .unwrap();
        let chosen = json!({ "table_ids": [choices["tables"][0]["id"]] });
        let (status, body) = user.req(Method::PUT, &selection, Some(chosen)).await;
        assert_eq!(
            (status, body["code"].as_str()),
            (StatusCode::CONFLICT, Some("source_not_ready"))
        );
    }
}

#[sqlx::test]
async fn delete_source_online_removes_secret_immediately_and_offline_flushes_on_reconnect(
    db: PgPool,
) {
    let server = start(db.clone()).await;
    let owner = Owner::new(&server).await;
    let (runner_id, code) = owner.create().await;
    let folder = TestFolder::new();
    let runner = start_connector_runner(&server, &folder, Some(&code)).await;
    runner_support::known(&server.state, runner_id).await;

    let user = UserClient {
        token: owner.token.clone(),
        app: app::router(server.state.clone()),
        origin: server.state.config.public_origin.clone(),
    };
    let project_id = user.create_project("Secrets").await;
    attach_runner(&db, project_id, runner_id).await;

    // 1. Online delete removes secret immediately and leaves pending queue empty.
    let (st, src_a) = user
        .req(
            Method::POST,
            &format!("/api/v1/projects/{project_id}/sources"),
            Some(json!({
                "name": "Online Source",
                "kind": "memory",
                "config": {},
                "sealed_secret": seal_secret(&runner.keys, project_id, &json!({}), "pw-a"),
            })),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED);
    let src_a_id: Uuid = src_a["id"].as_str().unwrap().parse().unwrap();
    assert!(
        runner
            .secrets
            .get("source", &src_a_id.to_string())
            .unwrap()
            .is_some()
    );

    let (st, _) = user
        .req(
            Method::DELETE,
            &format!("/api/v1/projects/{project_id}/sources/{src_a_id}"),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    assert!(
        runner
            .secrets
            .get("source", &src_a_id.to_string())
            .unwrap()
            .is_none()
    );
    let queued: i64 = sqlx::query_scalar("SELECT count(*) FROM pending_secret_deletions")
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(queued, 0);

    // 2. Offline delete queues removal and flushes on runner reconnect.
    let (st, src_b) = user
        .req(
            Method::POST,
            &format!("/api/v1/projects/{project_id}/sources"),
            Some(json!({
                "name": "Offline Source",
                "kind": "memory",
                "config": {},
                "sealed_secret": seal_secret(&runner.keys, project_id, &json!({}), "pw-b"),
            })),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED);
    let src_b_id: Uuid = src_b["id"].as_str().unwrap().parse().unwrap();

    // Also create source C for project-delete cleanup test.
    let (st, src_c) = user
        .req(
            Method::POST,
            &format!("/api/v1/projects/{project_id}/sources"),
            Some(json!({
                "name": "Project Cascade Source",
                "kind": "memory",
                "config": {},
                "sealed_secret": seal_secret(&runner.keys, project_id, &json!({}), "pw-c"),
            })),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED);
    let src_c_id: Uuid = src_c["id"].as_str().unwrap().parse().unwrap();

    // Wait for initial discoveries to finish, then stop runner.
    wait_discovery(&user, project_id, src_b_id, "succeeded").await;
    wait_discovery(&user, project_id, src_c_id, "succeeded").await;
    drop(runner);
    timeout(PATIENCE, async {
        while server.state.runners.get(runner_id).is_some() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();

    let (st, _) = user
        .req(
            Method::DELETE,
            &format!("/api/v1/projects/{project_id}/sources/{src_b_id}"),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let queued_after_b: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pending_secret_deletions WHERE runner_id = $1 AND source_id = $2",
    )
    .bind(runner_id)
    .bind(src_b_id)
    .fetch_one(&db)
    .await
    .unwrap();
    assert_eq!(queued_after_b, 1);

    // Delete whole project while offline -> queues src_c too.
    let (st, _) = user
        .req(
            Method::DELETE,
            &format!("/api/v1/projects/{project_id}"),
            Some(json!({ "confirm_name": "Secrets" })),
        )
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let queued_total: i64 =
        sqlx::query_scalar("SELECT count(*) FROM pending_secret_deletions WHERE runner_id = $1")
            .bind(runner_id)
            .fetch_one(&db)
            .await
            .unwrap();
    assert_eq!(queued_total, 2);

    // Reconnect runner with the same data folder -> queued deletions flush automatically.
    let runner_reconnected = start_connector_runner(&server, &folder, None).await;
    let _ = &runner_reconnected.status;
    timeout(PATIENCE, async {
        loop {
            let remaining: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM pending_secret_deletions WHERE runner_id = $1",
            )
            .bind(runner_id)
            .fetch_one(&db)
            .await
            .unwrap();
            if remaining == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("pending deletions flushed on reconnect");

    assert!(
        runner_reconnected
            .secrets
            .get("source", &src_b_id.to_string())
            .unwrap()
            .is_none()
    );
    assert!(
        runner_reconnected
            .secrets
            .get("source", &src_c_id.to_string())
            .unwrap()
            .is_none()
    );
}

#[sqlx::test]
async fn discover_2000_tables_runs_in_background_without_blocking_app(db: PgPool) {
    let server = start(db.clone()).await;
    let owner = Owner::new(&server).await;
    let (runner_id, code) = owner.create().await;
    let folder = TestFolder::new();
    let _runner = start_connector_runner(&server, &folder, Some(&code)).await;
    runner_support::known(&server.state, runner_id).await;

    let user = UserClient {
        token: owner.token.clone(),
        app: app::router(server.state.clone()),
        origin: server.state.config.public_origin.clone(),
    };
    let project_id = user.create_project("Big Schema").await;
    attach_runner(&db, project_id, runner_id).await;

    let mut ws = browser::open(&server, owner.account_id).await;

    let (st, created) = user
        .req(
            Method::POST,
            &format!("/api/v1/projects/{project_id}/sources"),
            Some(json!({
                "name": "2000 Tables",
                "kind": "memory",
                "config": {
                    "table_count": 2000,
                    "schema_count": 10,
                    "columns_per_table": 5,
                    "batch_delay_ms": 15
                }
            })),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED);
    let source_id: Uuid = created["id"].as_str().unwrap().parse().unwrap();
    wait_discovery(&user, project_id, source_id, "succeeded").await;

    // Trigger explicit refresh and verify 202 Accepted returns non-blocking (< 200 ms).
    let start_refresh = Instant::now();
    let (st, accepted) = user
        .req(
            Method::POST,
            &format!("/api/v1/projects/{project_id}/sources/{source_id}/refresh"),
            None,
        )
        .await;
    let refresh_elapsed = start_refresh.elapsed();
    assert_eq!(st, StatusCode::ACCEPTED);
    assert_eq!(accepted["status"], "running");
    assert!(
        refresh_elapsed < Duration::from_millis(200),
        "refresh blocked for {refresh_elapsed:?}"
    );

    // Concurrent app API calls remain responsive (< 200 ms each) while discovery streams.
    for _ in 0..5 {
        let t0 = Instant::now();
        let (st_p, _) = user.req(Method::GET, "/api/v1/projects", None).await;
        let (st_s, _) = user
            .req(
                Method::GET,
                &format!("/api/v1/projects/{project_id}/sources"),
                None,
            )
            .await;
        assert_eq!(st_p, StatusCode::OK);
        assert_eq!(st_s, StatusCode::OK);
        assert!(
            t0.elapsed() < Duration::from_millis(200),
            "API call blocked for {:?}",
            t0.elapsed()
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    // Wait for live WS events confirming running -> succeeded.
    let mut saw_running = false;
    let mut saw_succeeded = false;
    timeout(PATIENCE, async {
        while !saw_succeeded {
            let msg = next_event(&mut ws).await;
            if msg["type"] == "source_discovery" && msg["source_id"] == source_id.to_string() {
                if msg["status"] == "running" {
                    saw_running = true;
                } else if msg["status"] == "succeeded" && msg["tables_discovered"] == 2000 {
                    saw_succeeded = true;
                }
            }
        }
    })
    .await
    .expect("received live discovery succeeded event");
    assert!(saw_running);

    let (st, schemas) = user
        .req(
            Method::GET,
            &format!("/api/v1/projects/{project_id}/sources/{source_id}/schemas"),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(schemas.as_array().unwrap().len(), 10);

    let table_count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM catalog_tables WHERE source_id = $1")
            .bind(source_id)
            .fetch_one(&db)
            .await
            .unwrap();
    let column_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM catalog_columns c JOIN catalog_tables t ON t.id = c.table_id WHERE t.source_id = $1",
    )
    .bind(source_id)
    .fetch_one(&db)
    .await
    .unwrap();
    assert_eq!(table_count, 2_000);
    assert_eq!(column_count, 10_000);
}

/// A server with a project whose runner answers in its own way.
struct Setup {
    server: TestServer,
    folder: TestFolder,
    runner: RunningConnectorRunner,
    runner_id: Uuid,
    user: Arc<UserClient>,
    project_id: Uuid,
}

impl Setup {
    async fn new(db: &PgPool, handlers: impl FnOnce(FeatureContext) -> Handlers) -> Self {
        let server = start(db.clone()).await;
        let owner = Owner::new(&server).await;
        let (runner_id, code) = owner.create().await;
        let folder = TestFolder::new();
        let runner = start_runner_with(&server, &folder, Some(&code), handlers).await;
        runner_support::known(&server.state, runner_id).await;
        let user = Arc::new(UserClient {
            token: owner.token.clone(),
            app: app::router(server.state.clone()),
            origin: server.state.config.public_origin.clone(),
        });
        let project_id = user.create_project("Project").await;
        attach_runner(db, project_id, runner_id).await;
        Self {
            server,
            folder,
            runner,
            runner_id,
            user,
            project_id,
        }
    }

    /// Sends the request for a new source with a password.
    fn create(&self) -> tokio::task::JoinHandle<(StatusCode, Value)> {
        let user = self.user.clone();
        let path = format!("/api/v1/projects/{}/sources", self.project_id);
        let body = json!({
            "name": "Source",
            "kind": "memory",
            "config": {},
            "sealed_secret": seal_secret(&self.runner.keys, self.project_id, &json!({}), "pw"),
        });
        tokio::spawn(async move { user.req(Method::POST, &path, Some(body)).await })
    }
}

async fn count(db: &PgPool, table: &str) -> i64 {
    let query = format!("SELECT count(*) FROM {table}");
    sqlx::query_scalar(sqlx::AssertSqlSafe(query))
        .fetch_one(db)
        .await
        .unwrap()
}

async fn until_queue_is_empty(db: &PgPool) {
    let empty = async {
        while count(db, "pending_secret_deletions").await > 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    timeout(PATIENCE, empty)
        .await
        .expect("the queue is worked off");
}

/// Accepts all settings and finds no tables.
fn quiet() -> Handlers {
    Handlers::new()
        .on(async |_: CheckSourceConfig, _| Ok::<_, Failure>(CheckSourceConfigAnswer {}))
        .on(async |_: DiscoverSource, _| {
            Ok::<_, Failure>(DiscoverSummary {
                schema_count: 0,
                table_count: 0,
                column_count: 0,
                warnings: Vec::new(),
            })
        })
}

/// The connection ends while the runner stores the secret of a new source.
async fn lose_the_answer(db: PgPool, is_stored: bool) {
    let reached = Arc::new(Notify::new());
    let at_runner = reached.clone();
    let setup = Setup::new(&db, |context| {
        let secrets = context.source_secrets;
        quiet().on(move |put: PutSourceSecret, _| {
            let (secrets, reached) = (secrets.clone(), at_runner.clone());
            async move {
                if is_stored {
                    store(&secrets, &put);
                }
                reached.notify_one();
                std::future::pending::<Result<PutSourceSecretAnswer, Failure>>().await
            }
        })
    })
    .await;

    let request = setup.create();
    timeout(PATIENCE, reached.notified()).await.unwrap();
    let source_id: Uuid = sqlx::query_scalar("SELECT id FROM sources")
        .fetch_one(&db)
        .await
        .unwrap();
    let Setup {
        server,
        folder,
        runner,
        runner_id,
        ..
    } = setup;
    let id = source_id.to_string();
    let secrets = runner.secrets.clone();
    assert_eq!(secrets.get("source", &id).unwrap().is_some(), is_stored);
    drop(runner);

    let (status, body) = timeout(PATIENCE, request).await.unwrap().unwrap();
    assert_eq!(
        (status.as_u16(), body["code"].as_str()),
        (503, Some("runner_offline"))
    );
    assert_eq!(count(&db, "sources").await, 0);
    let queued: Uuid =
        sqlx::query_scalar("SELECT source_id FROM pending_secret_deletions WHERE runner_id = $1")
            .bind(runner_id)
            .fetch_one(&db)
            .await
            .unwrap();
    assert_eq!(queued, source_id);

    let _runner = start_connector_runner(&server, &folder, None).await;
    until_queue_is_empty(&db).await;
    assert!(secrets.get("source", &id).unwrap().is_none());
}

fn store(secrets: &SourceSecrets, put: &PutSourceSecret) {
    let binding = SecretBinding::new(
        put.project_id,
        &MemoryConnector::new().descriptor(),
        &put.config,
    );
    let secret = SecretMap::from_pairs([("password", "pw")]);
    secrets.put(put.source_id, &binding, &secret).unwrap();
}

#[sqlx::test]
async fn a_cut_before_the_runner_stored_the_secret_queues_its_deletion(db: PgPool) {
    lose_the_answer(db, false).await;
}

#[sqlx::test]
async fn a_cut_after_the_runner_stored_the_secret_queues_its_deletion(db: PgPool) {
    lose_the_answer(db, true).await;
}

#[sqlx::test]
async fn a_failed_answer_deletes_the_secret_that_was_stored_anyway(db: PgPool) {
    let setup = Setup::new(&db, |context| {
        let (putting, deleting) = (context.source_secrets.clone(), context.source_secrets);
        quiet()
            .on(move |put: PutSourceSecret, _| {
                store(&putting, &put);
                async { Err::<PutSourceSecretAnswer, _>(Failure::new(Failure::INTERNAL, "late")) }
            })
            .on(move |delete: DeleteSourceSecret, _| {
                let deleted = deleting.delete(delete.source_id).unwrap();
                async move { Ok::<_, Failure>(DeleteSourceSecretAnswer { deleted }) }
            })
    })
    .await;

    let (status, _) = setup.create().await.unwrap();
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert_eq!(count(&db, "sources").await, 0);
    until_queue_is_empty(&db).await;
    assert!(setup.runner.secrets.list_ids("source").unwrap().is_empty());
    let deleted = setup.runner.secrets.list_ids("deleted_source").unwrap();
    assert_eq!(deleted.len(), 1);
}

#[sqlx::test]
async fn a_browser_that_leaves_does_not_stop_a_new_source_halfway(db: PgPool) {
    let (reached, go_on) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    let at_runner = (reached.clone(), go_on.clone());
    let setup = Setup::new(&db, |context| {
        let secrets = context.source_secrets;
        quiet().on(move |put: PutSourceSecret, _| {
            let (secrets, (reached, go_on)) = (secrets.clone(), at_runner.clone());
            async move {
                reached.notify_one();
                go_on.notified().await;
                store(&secrets, &put);
                Ok::<_, Failure>(PutSourceSecretAnswer {})
            }
        })
    })
    .await;

    let request = setup.create();
    timeout(PATIENCE, reached.notified()).await.unwrap();
    request.abort();
    let _ = request.await;
    go_on.notify_one();

    let source_id = sqlx::query_scalar("SELECT id FROM sources")
        .fetch_one(&db)
        .await
        .unwrap();
    wait_discovery(&setup.user, setup.project_id, source_id, "succeeded").await;
    let stored = setup.runner.secrets.list_ids("source").unwrap();
    assert_eq!(stored, [source_id.to_string()]);
}

#[sqlx::test]
async fn a_source_is_not_added_to_a_runner_that_the_project_left(db: PgPool) {
    let (reached, go_on) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    let at_runner = (reached.clone(), go_on.clone());
    let setup = Setup::new(&db, |_| {
        Handlers::new().on(move |_: CheckSourceConfig, _| {
            let (reached, go_on) = at_runner.clone();
            async move {
                reached.notify_one();
                go_on.notified().await;
                Ok::<_, Failure>(CheckSourceConfigAnswer {})
            }
        })
    })
    .await;

    let request = setup.create();
    timeout(PATIENCE, reached.notified()).await.unwrap();
    let path = format!("/api/v1/projects/{}", setup.project_id);
    let detach = json!({ "runner_id": null });
    let (status, body) = setup.user.req(Method::PATCH, &path, Some(detach)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    go_on.notify_one();

    let (status, body) = request.await.unwrap();
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["code"], "project_runner_changed");
    assert_eq!(count(&db, "sources").await, 0);
}

#[sqlx::test]
async fn an_endless_catalog_line_ends_the_discovery(db: PgPool) {
    let stopped = Arc::new(Notify::new());
    let at_runner = stopped.clone();
    let setup = Setup::new(&db, |_| {
        Handlers::new()
            .on(async |_: CheckSourceConfig, _| Ok::<_, Failure>(CheckSourceConfigAnswer {}))
            .on(async |_: PutSourceSecret, _| Ok::<_, Failure>(PutSourceSecretAnswer {}))
            .on(move |_: DiscoverSource, incoming| {
                let stopped = at_runner.clone();
                async move {
                    let piece = data2dash_protocol::Bytes::from(vec![b' '; 256 * 1024]);
                    while incoming.send(piece.clone()).await.is_ok() {}
                    stopped.notify_one();
                    Err::<DiscoverSummary, _>(Failure::new(Failure::CANCELLED, "stopped"))
                }
            })
    })
    .await;

    let (status, created) = setup.create().await.unwrap();
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let source_id = created["id"].as_str().unwrap().parse().unwrap();
    let failed = wait_discovery(&setup.user, setup.project_id, source_id, "failed").await;
    assert_eq!(failed["discovery_error_code"], "catalog_too_large");
    timeout(PATIENCE, stopped.notified())
        .await
        .expect("the runner is told to stop");
}

#[sqlx::test]
async fn a_new_start_of_the_server_ends_old_discoveries(db: PgPool) {
    let setup = Setup::new(&db, features::handlers).await;
    let (_, created) = setup.create().await.unwrap();
    let source_id = created["id"].as_str().unwrap().parse().unwrap();
    wait_discovery(&setup.user, setup.project_id, source_id, "succeeded").await;
    sqlx::query("UPDATE sources SET discovery_status = 'running'")
        .execute(&db)
        .await
        .unwrap();

    data2dash_server::features::sources::fail_interrupted_discoveries(&db)
        .await
        .unwrap();
    let failed = wait_discovery(&setup.user, setup.project_id, source_id, "failed").await;
    assert_eq!(failed["discovery_error_code"], "discovery_interrupted");
}

/// Deletes the account of `user`, which needs no password.
async fn delete_account(user: &UserClient) -> StatusCode {
    let (_, account) = user.req(Method::GET, "/api/v1/auth/me", None).await;
    let body = json!({ "confirm_email": account["email"] });
    let (status, _) = user
        .req(Method::DELETE, "/api/v1/auth/account", Some(body))
        .await;
    status
}

/// Whether the preview says that a password stays on a runner.
async fn warns_of_offline_secrets(user: &UserClient) -> bool {
    let (status, body) = user.req(Method::GET, "/api/v1/auth/account", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body["offline_secrets"].as_bool().unwrap()
}

/// Creates a source and waits until its password is on the runner.
async fn stored_source(setup: &Setup) -> Uuid {
    let (status, body) = setup.create().await.unwrap();
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let id: Uuid = body["id"].as_str().unwrap().parse().unwrap();
    wait_discovery(&setup.user, setup.project_id, id, "succeeded").await;
    id
}

/// Stores passwords as a real runner does, and finds no tables.
fn storing(secrets: Arc<SourceSecrets>) -> Handlers {
    quiet().on(move |put: PutSourceSecret, _| {
        store(&secrets, &put);
        async { Ok::<_, Failure>(PutSourceSecretAnswer {}) }
    })
}

/// Also deletes them.
fn keeping(secrets: Arc<SourceSecrets>) -> Handlers {
    let deleting = secrets.clone();
    storing(secrets).on(move |delete: DeleteSourceSecret, _| {
        let deleted = deleting.delete(delete.source_id).unwrap();
        async move { Ok::<_, Failure>(DeleteSourceSecretAnswer { deleted }) }
    })
}

#[sqlx::test]
async fn deleting_an_account_deletes_the_passwords_on_its_online_runner(db: PgPool) {
    let setup = Setup::new(&db, |context| keeping(context.source_secrets)).await;
    let kept = stored_source(&setup).await;
    // A source that is gone already, whose password still waits to be deleted.
    let (status, body) = setup
        .user
        .req(
            Method::POST,
            &format!("/api/v1/projects/{}/sources", setup.project_id),
            Some(json!({
                "name": "Queued",
                "kind": "memory",
                "config": {},
                "sealed_secret": seal_secret(&setup.runner.keys, setup.project_id, &json!({}), "pw"),
            })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let queued: Uuid = body["id"].as_str().unwrap().parse().unwrap();
    sqlx::query(
        "INSERT INTO pending_secret_deletions (id, runner_id, source_id) VALUES ($1, $2, $3)",
    )
    .bind(Uuid::now_v7())
    .bind(setup.runner_id)
    .bind(queued)
    .execute(&db)
    .await
    .unwrap();
    sqlx::query("DELETE FROM sources WHERE id = $1")
        .bind(queued)
        .execute(&db)
        .await
        .unwrap();
    let secrets = setup.runner.secrets.clone();
    assert!(secrets.get("source", &kept.to_string()).unwrap().is_some());
    assert!(
        secrets
            .get("source", &queued.to_string())
            .unwrap()
            .is_some()
    );
    assert!(!warns_of_offline_secrets(&setup.user).await);

    assert_eq!(delete_account(&setup.user).await, StatusCode::NO_CONTENT);

    // Done before the answer.
    assert!(secrets.list_ids("source").unwrap().is_empty());
}

#[sqlx::test]
async fn deleting_an_account_says_that_an_offline_runner_keeps_its_passwords(db: PgPool) {
    let setup = Setup::new(&db, |context| keeping(context.source_secrets)).await;
    let id = stored_source(&setup).await;
    let Setup {
        server,
        folder: _folder,
        runner,
        runner_id,
        user,
        ..
    } = setup;
    let secrets = runner.secrets.clone();
    drop(runner);
    let gone = async {
        while server.state.runners.get(runner_id).is_some() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    timeout(PATIENCE, gone).await.expect("the runner is gone");

    assert!(warns_of_offline_secrets(&user).await);
    assert_eq!(delete_account(&user).await, StatusCode::NO_CONTENT);
    assert_eq!(count(&db, "users").await, 0);
    assert!(secrets.get("source", &id.to_string()).unwrap().is_some());
}

#[sqlx::test]
async fn a_runner_that_does_not_answer_does_not_hold_up_the_deletion(db: PgPool) {
    let asked = Arc::new(Notify::new());
    let at_runner = asked.clone();
    let setup = Setup::new(&db, |context| {
        storing(context.source_secrets).on(move |_: DeleteSourceSecret, _| {
            at_runner.notify_one();
            std::future::pending::<Result<DeleteSourceSecretAnswer, Failure>>()
        })
    })
    .await;
    stored_source(&setup).await;

    let status = timeout(PATIENCE, delete_account(&setup.user))
        .await
        .expect("the deletion does not wait for the runner");

    assert_eq!(status, StatusCode::NO_CONTENT);
    timeout(Duration::ZERO, asked.notified())
        .await
        .expect("the runner was asked");
    assert_eq!(count(&db, "users").await, 0);
    assert!(setup.server.state.runners.get(setup.runner_id).is_none());
}

/// No AI program: these tests are about data sources.
fn agents(layout: &DataLayout) -> Arc<Agents> {
    let chats = Chats::open(layout).unwrap();
    let limits = TurnLimits::default();
    Arc::new(Agents::new(layout.clone(), chats, limits, Vec::new()))
}
