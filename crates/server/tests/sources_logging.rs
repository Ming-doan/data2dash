//! Source secrets (both plaintext and HPKE ciphertext) must never reach any server database
//! table or any server log line, even at `trace`. This file holds one test because it installs the
//! process-wide tracing subscriber.

mod runner_support;
mod support;

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    body::Body,
    http::{Method, Request, StatusCode, header},
};
use base64::{Engine as _, prelude::BASE64_STANDARD};
use data2dash_protocol::{
    identity::{Base64, PublicKeys},
    sources::secret_aad,
};
use data2dash_runner::{
    agents::{Agents, Chats, TurnLimits},
    client::{Client, Status},
    connect::{Network, ProxySettings, ServerAddress, Trust},
    connectors::{ConnectorRegistry, memory::MemoryConnector, source_secrets::SourceSecrets},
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
    FAST, PATIENCE,
    pairing::{Owner, start},
};
use rustls::RootCertStore;
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::{sync::watch, time::timeout};
use tokio_util::sync::CancellationToken;
use tracing_subscriber::{EnvFilter, util::SubscriberInitExt};
use uuid::Uuid;

use support::folder::TestFolder;

#[derive(Clone, Default)]
struct Output(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Output {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn seal_secret(
    keys: &PublicKeys,
    project_id: Uuid,
    kind: &str,
    destination: Value,
    password: &str,
) -> (Value, String, String) {
    let pk = <X25519HkdfSha256 as hpke::Kem>::PublicKey::from_bytes(&keys.sealing_key.0).unwrap();
    let aad = secret_aad(keys, project_id, kind);
    let plaintext = serde_json::to_vec(&json!({
        "secrets": { "password": password },
        "destination": destination,
    }))
    .unwrap();
    let (enc, ct) = single_shot_seal::<AesGcm256, HkdfSha256, X25519HkdfSha256>(
        &OpModeS::Base,
        &pk,
        data2dash_protocol::sources::HPKE_INFO,
        &plaintext,
        &aad,
    )
    .unwrap();
    let enc_b64 = Base64(enc.to_bytes().into()).encode();
    let ct_b64 = BASE64_STANDARD.encode(ct);
    let json = json!({
        "version": 1,
        "enc": enc_b64,
        "ciphertext": ct_b64,
    });
    (json, enc_b64, ct_b64)
}

#[sqlx::test]
async fn source_secrets_never_appear_in_server_database_or_logs(db: PgPool) {
    let output = Output::default();
    let writer = output.clone();
    data2dash_server::logging::subscriber(EnvFilter::new("trace"), move || writer.clone()).init();

    let server = start(db.clone()).await;
    let owner = Owner::new(&server).await;
    let (runner_id, code) = owner.create().await;
    let folder = TestFolder::new();

    let address = ServerAddress::parse(&format!("http://{}", server.address)).unwrap();
    let layout = DataLayout::init(&folder, None).unwrap();
    let credentials = StoredCredentials::load(
        &address,
        IdentityFiles::open(layout.root()).unwrap(),
        Some(&code.to_string()),
    )
    .unwrap();
    let keys = *credentials.identity().public();
    let identity = credentials.identity_arc();
    let secrets = Arc::new(SecretStore::open(&layout.secrets_dir()).unwrap());
    let projects = Arc::new(ProjectRegistry::open(&layout, None).unwrap());
    let mut registry = ConnectorRegistry::new();
    registry.register(Arc::new(MemoryConnector::new()));
    let files = Files::for_tests(&layout, &projects);

    let handlers = features::handlers(FeatureContext {
        identity,
        source_secrets: Arc::new(SourceSecrets::new(secrets)),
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
    let client = Client {
        timing: FAST,
        ..Client::new(
            address,
            Network {
                proxy: ProxySettings::default(),
                trust: Trust::only(RootCertStore::empty()),
            },
            credentials,
            handlers,
        )
    };
    let stop = CancellationToken::new();
    let (tx, mut rx) = watch::channel(Status::Connecting);
    tokio::spawn(client.run(tx, stop.clone()));
    let _guard = stop.drop_guard();
    timeout(PATIENCE, rx.wait_for(|s| matches!(s, Status::Online(_))))
        .await
        .unwrap()
        .unwrap();
    runner_support::known(&server.state, runner_id).await;

    let app = app::router(server.state.clone());
    let send = |method: Method, path: String, raw_body: Option<String>| {
        let app = app.clone();
        let origin = server.state.config.public_origin.clone();
        let token = owner.token.clone();
        async move {
            let mut req = Request::builder()
                .method(method)
                .uri(&path)
                .header(header::ORIGIN, &origin)
                .header(header::COOKIE, format!("d2d_session={token}"));
            let body = match raw_body {
                Some(raw) => {
                    req = req.header(header::CONTENT_TYPE, "application/json");
                    Body::from(raw)
                }
                None => Body::empty(),
            };
            let res = support::send(&app, "198.51.100.1", req.body(body).unwrap()).await;
            let status = res.status();
            let text = support::text(res).await;
            (status, text)
        }
    };

    let (_, proj_text) = send(
        Method::POST,
        "/api/v1/projects".to_owned(),
        Some(json!({ "name": "Secret Scan" }).to_string()),
    )
    .await;
    let project_id: Uuid = serde_json::from_str::<Value>(&proj_text).unwrap()["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    sqlx::query("UPDATE projects SET runner_id = $1 WHERE id = $2")
        .bind(runner_id)
        .bind(project_id)
        .execute(&db)
        .await
        .unwrap();

    let pw_test = "s3ntinel-Test-Passw0rd-18!";
    let pw_create = "s3ntinel-Create-Passw0rd-18!";
    let pw_update = "s3ntinel-Update-Passw0rd-18!";
    let pw_malformed = "s3ntinel-Malformed-Passw0rd-18!";

    let (sealed_test, enc_test, ct_test) =
        seal_secret(&keys, project_id, "memory", json!({}), pw_test);
    let (sealed_create, enc_create, ct_create) = seal_secret(
        &keys,
        project_id,
        "memory",
        json!({ "host": "db.example.com" }),
        pw_create,
    );
    let (sealed_update, enc_update, ct_update) = seal_secret(
        &keys,
        project_id,
        "memory",
        json!({ "host": "db.example.com" }),
        pw_update,
    );

    let (st, res_test) = send(
        Method::POST,
        format!("/api/v1/projects/{project_id}/sources/test"),
        Some(
            json!({
                "kind": "memory",
                "config": { "expected_password": pw_test },
                "sealed_secret": sealed_test,
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        serde_json::from_str::<Value>(&res_test).unwrap()["ok"],
        true
    );

    let (st, res_create) = send(
        Method::POST,
        format!("/api/v1/projects/{project_id}/sources"),
        Some(
            json!({
                "name": "Audited",
                "kind": "memory",
                "config": { "host": "db.example.com" },
                "sealed_secret": sealed_create,
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let source_id: Uuid = serde_json::from_str::<Value>(&res_create).unwrap()["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();

    let (st, _) = send(
        Method::PATCH,
        format!("/api/v1/projects/{project_id}/sources/{source_id}"),
        Some(
            json!({
                "sealed_secret": sealed_update,
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, res_saved_test) = send(
        Method::POST,
        format!("/api/v1/projects/{project_id}/sources/{source_id}/test"),
        Some(
            json!({ "config": { "host": "db.example.com", "expected_password": pw_update } })
                .to_string(),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        serde_json::from_str::<Value>(&res_saved_test).unwrap()["ok"],
        true
    );

    // Malformed JSON containing a sentinel password.
    let (st, _) = send(
        Method::POST,
        format!("/api/v1/projects/{project_id}/sources"),
        Some(format!(r#"{{"name":"Broken","password":"{pw_malformed}""#)),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Wait briefly for initial background discovery to write catalog rows too.
    timeout(PATIENCE, async {
        loop {
            let status: String =
                sqlx::query_scalar("SELECT discovery_status FROM sources WHERE id = $1")
                    .bind(source_id)
                    .fetch_one(&db)
                    .await
                    .unwrap();
            if status == "succeeded" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();

    // Scan EVERY table in the PostgreSQL database (`public` schema).
    let tables: Vec<String> = sqlx::query_scalar(
        "SELECT tablename FROM pg_tables WHERE schemaname = 'public' ORDER BY tablename",
    )
    .fetch_all(&db)
    .await
    .unwrap();
    assert!(tables.contains(&"sources".to_owned()));
    assert!(tables.contains(&"catalog_tables".to_owned()));

    let mut all_db_rows = String::new();
    for table in tables {
        let query = format!(r#"SELECT to_jsonb(t)::text FROM "{table}" t"#);
        let rows: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(query))
            .fetch_all(&db)
            .await
            .unwrap();
        for row in rows {
            all_db_rows.push_str(&row);
            all_db_rows.push('\n');
        }
    }

    let logs = String::from_utf8(output.0.lock().unwrap().clone()).unwrap();
    assert!(!logs.is_empty());

    let needles = [
        pw_test,
        pw_create,
        pw_update,
        pw_malformed,
        &enc_test,
        &ct_test,
        &enc_create,
        &ct_create,
        &enc_update,
        &ct_update,
    ];
    for needle in needles {
        assert!(
            !all_db_rows.contains(needle),
            "secret leaked into DB: {needle}"
        );
        assert!(!logs.contains(needle), "secret leaked into logs: {needle}");
    }
}

/// No AI program: these tests are about data sources.
fn agents(layout: &DataLayout) -> Arc<Agents> {
    let chats = Chats::open(layout).unwrap();
    let limits = TurnLimits::default();
    Arc::new(Agents::new(layout.clone(), chats, limits, Vec::new()))
}
