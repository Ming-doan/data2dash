use std::{path::PathBuf, sync::Arc, time::Duration};

use base64::{Engine as _, prelude::BASE64_STANDARD};
use data2dash_protocol::{
    CallError, Item, Peer,
    identity::Base64,
    limits::Timing,
    sources::{
        CanonicalType, DeleteSourceSecret, DiscoverSource, DiscoveredTable, ListConnectors,
        PutSourceSecret, SealedSecret, TestSource, secret_aad,
    },
    transport::Transport,
};
use data2dash_runner::{
    connectors::{
        CellValue, ConnectorRegistry, QueryParam, SecretMap,
        conformance::{ConformanceFixture, run_conformance_suite},
        memory::MemoryConnector,
    },
    features::{self, FeatureContext},
    identity::IdentityFiles,
    layout::DataLayout,
    projects::ProjectRegistry,
    secrets::SecretStore,
};
use futures_util::{SinkExt, stream};
use hpke::{
    Deserializable, OpModeS, Serializable, aead::AesGcm256, kdf::HkdfSha256, kem::X25519HkdfSha256,
    single_shot_seal,
};
use serde_json::json;
use tokio::sync::mpsc;
use tokio_util::sync::PollSender;
use uuid::Uuid;

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        Self(std::env::temp_dir().join(format!("d2d-runner-conn-test-{}", Uuid::now_v7())))
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn memory_pair() -> (
    Peer,
    Peer,
    TempDir,
    Arc<SecretStore>,
    Arc<data2dash_runner::identity::Identity>,
) {
    let dir = TempDir::new();
    let layout = DataLayout::init(&dir.0, None).unwrap();
    let identity = Arc::new(
        IdentityFiles::open(layout.root())
            .unwrap()
            .identity()
            .unwrap(),
    );
    let secrets = Arc::new(SecretStore::open(&layout.secrets_dir()).unwrap());
    let projects = Arc::new(ProjectRegistry::open(&layout, None).unwrap());
    let mut registry = ConnectorRegistry::new();
    registry.register(Arc::new(MemoryConnector::new()));

    let handlers = Arc::new(features::handlers(FeatureContext {
        identity: identity.clone(),
        secrets: secrets.clone(),
        projects,
        connectors: Arc::new(registry),
    }));

    let (a_tx, mut b_rx) = mpsc::channel(16);
    let (b_tx, mut a_rx) = mpsc::channel(16);
    let t_a = Transport::new(
        PollSender::new(a_tx).sink_map_err(|_| data2dash_protocol::transport::TransportError::Lost),
        stream::poll_fn(move |cx| a_rx.poll_recv(cx).map(|item| item.map(Ok))),
    );
    let t_b = Transport::new(
        PollSender::new(b_tx).sink_map_err(|_| data2dash_protocol::transport::TransportError::Lost),
        stream::poll_fn(move |cx| b_rx.poll_recv(cx).map(|item| item.map(Ok))),
    );

    let (client_peer, client_conn) = Peer::new(
        t_a,
        1,
        Arc::new(data2dash_protocol::Handlers::new()),
        Timing::default(),
    );
    let (_server_peer, server_conn) = Peer::new(t_b, 1, handlers, Timing::default());
    tokio::spawn(client_conn.run());
    tokio::spawn(server_conn.run());

    (client_peer, _server_peer, dir, secrets, identity)
}

fn seal_for(
    identity: &data2dash_runner::identity::Identity,
    project_id: Uuid,
    kind: &str,
    plaintext: &[u8],
) -> SealedSecret {
    let pk =
        <X25519HkdfSha256 as hpke::Kem>::PublicKey::from_bytes(&identity.public().sealing_key.0)
            .unwrap();
    let aad = secret_aad(identity.public(), project_id, kind);
    let (enc, ct) = single_shot_seal::<AesGcm256, HkdfSha256, X25519HkdfSha256>(
        &OpModeS::Base,
        &pk,
        data2dash_protocol::sources::HPKE_INFO,
        plaintext,
        &aad,
    )
    .unwrap();
    SealedSecret {
        version: 1,
        enc: Base64(enc.to_bytes().into()),
        ciphertext: BASE64_STANDARD.encode(ct),
    }
}

#[tokio::test]
async fn memory_connector_passes_full_conformance_suite() {
    let connector = MemoryConnector::new();
    let fixture = ConformanceFixture {
        project_id: Uuid::now_v7(),
        valid_config: json!({
            "host": "db.example.com",
            "expected_password": "top-secret-password",
            "emit_write_warning": true,
        }),
        valid_secrets: SecretMap::from_pairs([("password", "top-secret-password")]),
        bad_credentials_secrets: SecretMap::from_pairs([("password", "wrong-needle-secret")]),
        secret_needle: "wrong-needle-secret".to_owned(),
        expected_schema: "public".to_owned(),
        expected_table: data2dash_runner::connectors::TableRef {
            database_name: "memory".to_owned(),
            schema_name: "public".to_owned(),
            name: "orders".to_owned(),
        },
        expected_columns: vec![
            "id".to_owned(),
            "customer_id".to_owned(),
            "amount".to_owned(),
        ],
        large_table: None,
        readonly_select_sql: "SELECT id, label FROM orders".to_owned(),
        parameterized_sql: "SELECT id FROM orders WHERE label = $1".to_owned(),
        parameterized_params: vec![QueryParam::Text("ok".to_owned())],
        expected_parameterized_min_rows: 1,
        write_attempt_sql: "DELETE FROM orders".to_owned(),
        slow_query_sql: "SELECT SLEEP(30)".to_owned(),
    };
    run_conformance_suite(&connector, &fixture).await;
}

#[test]
fn cell_value_wire_json_preserves_int64_uint64_and_decimal_precision() {
    assert_eq!(
        CellValue::Int64(i64::MAX).to_wire_json(),
        json!("9223372036854775807")
    );
    assert_eq!(
        CellValue::Uint64(u64::MAX).to_wire_json(),
        json!("18446744073709551615")
    );
    assert_eq!(
        CellValue::Decimal("12345678901234567890.12345".to_owned()).to_wire_json(),
        json!("12345678901234567890.12345")
    );
    assert_eq!(
        CellValue::Bytes(vec![1, 2, 3]).to_wire_json(),
        json!("AQID")
    );
    assert_eq!(CanonicalType::TimestampTz.as_str(), "timestamp_tz");
}

#[tokio::test]
async fn runner_handlers_seal_store_discover_and_delete_secrets() {
    let (peer, _other, _dir, secrets, identity) = memory_pair();
    let project_id = Uuid::now_v7();
    let source_id = Uuid::now_v7();

    let connectors = peer
        .call(ListConnectors {}, Duration::from_secs(5))
        .await
        .unwrap()
        .answer()
        .await
        .unwrap();
    assert_eq!(connectors.len(), 1);
    assert_eq!(connectors[0].kind, "memory");

    // Rejects secret field inside config.
    let err = peer
        .call(
            TestSource {
                project_id,
                source_id: None,
                kind: "memory".to_owned(),
                config: json!({ "password": "plain" }),
                sealed_secret: None,
            },
            Duration::from_secs(5),
        )
        .await
        .unwrap()
        .answer()
        .await
        .unwrap_err();
    assert!(matches!(err, CallError::Failed(f) if f.code == "source_config_invalid"));

    // Put sealed secret and discover NDJSON stream.
    let sealed = seal_for(
        &identity,
        project_id,
        "memory",
        br#"{"password":"my-db-password"}"#,
    );
    peer.call(
        PutSourceSecret {
            idempotency_key: Uuid::now_v7(),
            project_id,
            source_id,
            kind: "memory".to_owned(),
            sealed_secret: sealed,
        },
        Duration::from_secs(5),
    )
    .await
    .unwrap()
    .answer()
    .await
    .unwrap();
    assert!(
        secrets
            .get("source", &source_id.to_string())
            .unwrap()
            .is_some()
    );

    let test_ans = peer
        .call(
            TestSource {
                project_id,
                source_id: Some(source_id),
                kind: "memory".to_owned(),
                config: json!({ "expected_password": "my-db-password" }),
                sealed_secret: None,
            },
            Duration::from_secs(5),
        )
        .await
        .unwrap()
        .answer()
        .await
        .unwrap();
    assert!(test_ans.ok);

    let call = peer
        .call(
            DiscoverSource {
                project_id,
                source_id,
                kind: "memory".to_owned(),
                config: json!({ "expected_password": "my-db-password" }),
            },
            Duration::from_secs(5),
        )
        .await
        .unwrap();
    let mut ndjson = Vec::new();
    while let Some(item) = call.next().await.unwrap() {
        if let Item::Data(chunk) = item {
            ndjson.extend_from_slice(&chunk);
        }
    }
    let summary = call.answer().await.unwrap();
    let tables: Vec<DiscoveredTable> = String::from_utf8(ndjson)
        .unwrap()
        .lines()
        .filter(|line| !line.is_empty())
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(tables.len(), summary.table_count as usize);
    assert_eq!(summary.table_count, 3);

    // Delete secret.
    let del = peer
        .call(
            DeleteSourceSecret {
                idempotency_key: Uuid::now_v7(),
                source_id,
            },
            Duration::from_secs(5),
        )
        .await
        .unwrap()
        .answer()
        .await
        .unwrap();
    assert!(del.deleted);
    assert!(
        secrets
            .get("source", &source_id.to_string())
            .unwrap()
            .is_none()
    );
}
