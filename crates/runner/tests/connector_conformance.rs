use std::{path::PathBuf, sync::Arc, time::Duration};

use base64::{Engine as _, prelude::BASE64_STANDARD};
use data2dash_protocol::{
    CallError, Failure, Item, Peer, Request,
    identity::Base64,
    limits::Timing,
    sources::{
        CanonicalType, CheckSourceConfig, ConnectorCategory, ConnectorDescriptor,
        ConnectorErrorCode, DeleteSourceSecret, DiscoverSource, DiscoverSummary, DiscoveredTable,
        FieldGroup, FieldKind, FieldSpec, FileInputSpec, ListConnectors, PutSourceSecret,
        SealedSecret, SourceWarning, TestSource, TestSourceAnswer, secret_aad,
    },
    transport::Transport,
};
use data2dash_runner::{
    agents::{Agents, Chats, TurnLimits},
    connectors::{
        CellValue, Connector, ConnectorContext, ConnectorError, ConnectorRegistry, DiscoverSink,
        PreviewPage, PreviewRequest, QueryParam, QueryRequest, ResultSink, SecretMap, TableRef,
        conformance::{BadCredentials, ConformanceFixture, run_conformance_suite},
        memory::MemoryConnector,
        source_secrets::{SecretBinding, SourceSecretError, SourceSecrets},
    },
    features::{self, FeatureContext},
    files::Files,
    identity::IdentityFiles,
    layout::DataLayout,
    projects::ProjectRegistry,
    secrets::SecretStore,
};
use futures_util::{SinkExt, future::BoxFuture, stream};
use hpke::{
    Deserializable, OpModeS, Serializable, aead::AesGcm256, kdf::HkdfSha256, kem::X25519HkdfSha256,
    single_shot_seal,
};
use serde_json::{Value, json};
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
    let files = Files::for_tests(&layout, &projects);

    let handlers = Arc::new(features::handlers(FeatureContext {
        identity: identity.clone(),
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
    destination: Value,
    password: &str,
) -> SealedSecret {
    let content = json!({ "secrets": { "password": password }, "destination": destination });
    let pk =
        <X25519HkdfSha256 as hpke::Kem>::PublicKey::from_bytes(&identity.public().sealing_key.0)
            .unwrap();
    let aad = secret_aad(identity.public(), project_id, kind);
    let (enc, ct) = single_shot_seal::<AesGcm256, HkdfSha256, X25519HkdfSha256>(
        &OpModeS::Base,
        &pk,
        data2dash_protocol::sources::HPKE_INFO,
        content.to_string().as_bytes(),
        &aad,
    )
    .unwrap();
    SealedSecret {
        version: 1,
        enc: Base64(enc.to_bytes().into()),
        ciphertext: BASE64_STANDARD.encode(ct),
    }
}

fn database_fixture() -> ConformanceFixture {
    ConformanceFixture {
        project_id: Uuid::now_v7(),
        project_dir: None,
        valid_config: json!({
            "host": "db.example.com",
            "expected_password": "top-secret-password",
            "emit_write_warning": true,
        }),
        valid_secrets: SecretMap::from_pairs([("password", "top-secret-password")]),
        bad_credentials: Some(BadCredentials {
            secrets: SecretMap::from_pairs([("password", "wrong-needle-secret")]),
            needle: "wrong-needle-secret".to_owned(),
        }),
        expected_schema: "public".to_owned(),
        expected_table: TableRef {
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
    }
}

/// The memory connector with another form, and optionally with a file that must exist.
struct Changed {
    inner: MemoryConnector,
    change: fn(&mut ConnectorDescriptor),
    needs_file: bool,
    ignores_offset_cap: bool,
}

impl Changed {
    fn check_file(&self, ctx: &ConnectorContext<'_>) -> Result<(), ConnectorError> {
        let found = !self.needs_file
            || ctx.project_dir.is_some_and(|dir| {
                let name = ctx.config["path"].as_str().unwrap();
                dir.data.join(name).is_file()
            });
        found
            .then_some(())
            .ok_or_else(|| ConnectorError::new(ConnectorErrorCode::PathNotAllowed, "no such file"))
    }
}

impl Connector for Changed {
    fn descriptor(&self) -> ConnectorDescriptor {
        let mut descriptor = self.inner.descriptor();
        (self.change)(&mut descriptor);
        descriptor
    }

    fn validate_config(&self, config: &Value) -> Result<(), ConnectorError> {
        self.inner.validate_config(config)
    }

    fn static_warnings(&self, config: &Value) -> Vec<SourceWarning> {
        self.inner.static_warnings(config)
    }

    fn test_connection<'a>(
        &'a self,
        ctx: &'a ConnectorContext<'a>,
    ) -> BoxFuture<'a, Result<TestSourceAnswer, ConnectorError>> {
        Box::pin(async {
            self.check_file(ctx)?;
            self.inner.test_connection(ctx).await
        })
    }

    fn discover<'a>(
        &'a self,
        ctx: &'a ConnectorContext<'a>,
        sink: &'a mut dyn DiscoverSink,
    ) -> BoxFuture<'a, Result<DiscoverSummary, ConnectorError>> {
        Box::pin(async {
            self.check_file(ctx)?;
            self.inner.discover(ctx, sink).await
        })
    }

    fn preview_page<'a>(
        &'a self,
        ctx: &'a ConnectorContext<'a>,
        req: &'a PreviewRequest,
    ) -> BoxFuture<'a, Result<PreviewPage, ConnectorError>> {
        Box::pin(async move {
            self.check_file(ctx)?;
            let first = PreviewRequest {
                cursor: None,
                ..req.clone()
            };
            let req = if self.ignores_offset_cap { &first } else { req };
            self.inner.preview_page(ctx, req).await
        })
    }

    fn query<'a>(
        &'a self,
        ctx: &'a ConnectorContext<'a>,
        req: &'a QueryRequest,
        sink: &'a mut dyn ResultSink,
    ) -> BoxFuture<'a, Result<(), ConnectorError>> {
        Box::pin(async {
            self.check_file(ctx)?;
            self.inner.query(ctx, req, sink).await
        })
    }
}

fn file_form(descriptor: &mut ConnectorDescriptor) {
    let path = FieldSpec {
        key: "path".to_owned(),
        kind: FieldKind::FilePath,
        group: FieldGroup::Connection,
        destination: false,
        ..descriptor.fields[0].clone()
    };
    descriptor.category = ConnectorCategory::File;
    descriptor.fields = vec![path];
    descriptor.file_input = Some(FileInputSpec {
        extensions: vec!["csv".to_owned()],
        tables: false,
        import_field: None,
    });
}

#[tokio::test]
async fn a_database_with_a_login_passes_the_suite() {
    run_conformance_suite(&MemoryConnector::new(), &database_fixture()).await;
}

#[tokio::test]
async fn a_file_without_a_login_passes_the_suite() {
    let dir = TempDir::new();
    let layout = DataLayout::init(&dir.0, None).unwrap();
    let project_id = Uuid::now_v7();
    let projects = ProjectRegistry::open(&layout, None).unwrap();
    let project_dir = projects.ensure(project_id).unwrap();
    std::fs::write(project_dir.data.join("orders.csv"), "id\n1\n").unwrap();

    let connector = Changed {
        inner: MemoryConnector::new(),
        change: file_form,
        needs_file: true,
        ignores_offset_cap: false,
    };
    let fixture = ConformanceFixture {
        project_id,
        project_dir: Some(project_dir),
        valid_config: json!({ "path": "orders.csv" }),
        valid_secrets: SecretMap::empty(),
        bad_credentials: None,
        ..database_fixture()
    };
    run_conformance_suite(&connector, &fixture).await;
}

#[tokio::test]
#[should_panic(expected = "needs `bad_credentials`")]
async fn a_database_cannot_skip_the_check_of_bad_credentials() {
    let fixture = ConformanceFixture {
        bad_credentials: None,
        ..database_fixture()
    };
    run_conformance_suite(&MemoryConnector::new(), &fixture).await;
}

#[tokio::test]
#[should_panic(expected = "the field tls_mode must be a destination")]
async fn a_database_must_bind_its_tls_settings() {
    let connector = Changed {
        inner: MemoryConnector::new(),
        change: |descriptor| {
            for field in &mut descriptor.fields {
                field.destination = field.key == "host" || field.key == "port";
            }
        },
        needs_file: false,
        ignores_offset_cap: false,
    };
    run_conformance_suite(&connector, &database_fixture()).await;
}

#[tokio::test]
#[should_panic(expected = "rows after the last allowed offset")]
async fn a_preview_must_end_at_the_last_allowed_offset() {
    let connector = Changed {
        inner: MemoryConnector::new(),
        change: |_| {},
        needs_file: false,
        ignores_offset_cap: true,
    };
    let fixture = database_fixture();
    data2dash_runner::connectors::conformance::preview_page_caps_offset_at_10000(
        &connector, &fixture,
    )
    .await;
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

async fn call<R: Request>(peer: &Peer, request: R) -> Result<R::Answer, CallError> {
    let call = peer.call(request, Duration::from_secs(5)).await?;
    call.answer().await
}

fn failure_code<T: std::fmt::Debug>(result: Result<T, CallError>) -> String {
    match result.unwrap_err() {
        CallError::Failed(Failure { code, .. }) => code,
        other => panic!("another error: {other:?}"),
    }
}

/// A source whose password is stored for `db.example.com:5432` with TLS.
struct Stored {
    peer: Peer,
    _other: Peer,
    _dir: TempDir,
    secrets: Arc<SecretStore>,
    identity: Arc<data2dash_runner::identity::Identity>,
    project_id: Uuid,
    source_id: Uuid,
}

fn stored_config() -> Value {
    json!({
        "host": "db.example.com",
        "port": 5432,
        "tls_mode": "require",
        "expected_password": "my-db-password",
    })
}

fn stored_destination() -> Value {
    json!({ "host": "db.example.com", "port": 5432, "tls_mode": "require" })
}

impl Stored {
    async fn new() -> Self {
        let (peer, _other, _dir, secrets, identity) = memory_pair();
        let stored = Self {
            peer,
            _other,
            _dir,
            secrets,
            identity,
            project_id: Uuid::now_v7(),
            source_id: Uuid::now_v7(),
        };
        call(
            &stored.peer,
            stored.put(stored_config(), stored_destination()),
        )
        .await
        .unwrap();
        stored
    }

    fn put(&self, config: Value, destination: Value) -> PutSourceSecret {
        PutSourceSecret {
            idempotency_key: Uuid::now_v7(),
            project_id: self.project_id,
            source_id: self.source_id,
            kind: "memory".to_owned(),
            config,
            sealed_secret: self.sealed(destination),
        }
    }

    fn sealed(&self, destination: Value) -> SealedSecret {
        seal_for(
            &self.identity,
            self.project_id,
            "memory",
            destination,
            "my-db-password",
        )
    }

    fn test(&self, config: Value) -> TestSource {
        TestSource {
            project_id: self.project_id,
            source_id: Some(self.source_id),
            kind: "memory".to_owned(),
            config,
            sealed_secret: None,
        }
    }

    fn is_stored(&self) -> bool {
        let id = self.source_id.to_string();
        self.secrets.get("source", &id).unwrap().is_some()
    }
}

fn changed(key: &str, value: Value) -> Value {
    let mut config = stored_config();
    config[key] = value;
    config
}

#[tokio::test]
async fn runner_handlers_seal_store_discover_and_delete_secrets() {
    let stored = Stored::new().await;
    let peer = &stored.peer;
    assert!(stored.is_stored());

    let connectors = call(peer, ListConnectors {}).await.unwrap();
    assert_eq!(connectors.len(), 1);
    assert_eq!(connectors[0].kind, "memory");

    let answer = call(peer, stored.test(stored_config())).await.unwrap();
    assert!(answer.ok);

    let discovery = peer
        .call(
            DiscoverSource {
                project_id: stored.project_id,
                source_id: stored.source_id,
                kind: "memory".to_owned(),
                config: stored_config(),
            },
            Duration::from_secs(5),
        )
        .await
        .unwrap();
    let mut ndjson = Vec::new();
    while let Some(item) = discovery.next().await.unwrap() {
        if let Item::Data(chunk) = item {
            ndjson.extend_from_slice(&chunk);
        }
    }
    let summary = discovery.answer().await.unwrap();
    let tables: Vec<DiscoveredTable> = String::from_utf8(ndjson)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(tables.len(), summary.table_count as usize);
    assert_eq!(summary.table_count, 3);

    let delete = || DeleteSourceSecret {
        idempotency_key: Uuid::now_v7(),
        source_id: stored.source_id,
    };
    assert!(call(peer, delete()).await.unwrap().deleted);
    assert!(!stored.is_stored());
    assert!(!call(peer, delete()).await.unwrap().deleted);
}

#[tokio::test]
async fn a_stored_secret_is_refused_for_any_other_use() {
    let stored = Stored::new().await;
    let peer = &stored.peer;

    let mut without_port = stored_config();
    without_port.as_object_mut().unwrap().remove("port");
    let other_destinations = [
        changed("host", json!("evil.example.com")),
        changed("port", json!(5433)),
        changed("port", json!("5432")),
        changed("tls_mode", json!("disable")),
        without_port,
    ];
    for config in other_destinations {
        let tested = call(peer, stored.test(config.clone())).await;
        assert_eq!(failure_code(tested), "source_secret_required", "{config}");
        let discovered = DiscoverSource {
            project_id: stored.project_id,
            source_id: stored.source_id,
            kind: "memory".to_owned(),
            config: config.clone(),
        };
        let discovered = call(peer, discovered).await;
        assert_eq!(failure_code(discovered), "source_secret_required");
        let checked = CheckSourceConfig {
            project_id: stored.project_id,
            source_id: Some(stored.source_id),
            kind: "memory".to_owned(),
            config,
        };
        let checked = call(peer, checked).await;
        assert_eq!(failure_code(checked), "source_secret_required");
    }

    let other_project = TestSource {
        project_id: Uuid::now_v7(),
        ..stored.test(stored_config())
    };
    let refused = call(peer, other_project).await;
    assert_eq!(failure_code(refused), "source_secret_required");

    // Another source has no secret at all, so nothing is sent.
    let other_source = TestSource {
        source_id: Some(Uuid::now_v7()),
        ..stored.test(stored_config())
    };
    let answer = call(peer, other_source).await.unwrap();
    assert_eq!(
        answer.error.unwrap().code,
        ConnectorErrorCode::MissingSecret
    );

    // Settings that do not decide where the password goes may change.
    let renamed = changed("emit_write_warning", json!(true));
    assert!(call(peer, stored.test(renamed)).await.unwrap().ok);
}

#[tokio::test]
async fn a_stored_secret_is_refused_for_another_kind() {
    let dir = TempDir::new();
    let store = Arc::new(SecretStore::open(&dir.0).unwrap());
    let secrets = SourceSecrets::new(store);
    let (project_id, source_id) = (Uuid::now_v7(), Uuid::now_v7());
    let descriptor = MemoryConnector::new().descriptor();
    let other = ConnectorDescriptor {
        kind: "other".to_owned(),
        ..descriptor.clone()
    };
    let config = stored_config();
    let binding = SecretBinding::new(project_id, &descriptor, &config);
    let password = SecretMap::from_pairs([("password", "pw")]);
    secrets.put(source_id, &binding, &password).unwrap();

    let loaded = secrets.load(source_id, &binding).unwrap();
    assert_eq!(loaded.get("password"), Some("pw"));
    let other = SecretBinding::new(project_id, &other, &config);
    assert!(matches!(
        secrets.load(source_id, &other),
        Err(SourceSecretError::OtherUse)
    ));
}

#[tokio::test]
async fn a_sealed_secret_goes_only_where_the_browser_sealed_it_for() {
    let stored = Stored::new().await;
    let peer = &stored.peer;

    // The server passes the envelope on with a host of its own choice.
    let evil = changed("host", json!("evil.example.com"));
    let test = TestSource {
        source_id: None,
        sealed_secret: Some(stored.sealed(stored_destination())),
        ..stored.test(evil.clone())
    };
    assert_eq!(
        failure_code(call(peer, test).await),
        "source_secret_required"
    );
    let put = stored.put(evil.clone(), stored_destination());
    assert_eq!(
        failure_code(call(peer, put).await),
        "source_secret_required"
    );
    // The secret from before still works.
    assert!(call(peer, stored.test(stored_config())).await.unwrap().ok);

    // Entering the password again moves the source.
    let destination = json!({ "host": "evil.example.com", "port": 5432, "tls_mode": "require" });
    call(peer, stored.put(evil.clone(), destination))
        .await
        .unwrap();
    assert!(call(peer, stored.test(evil)).await.unwrap().ok);
}

#[tokio::test]
async fn a_late_secret_of_a_deleted_source_is_refused() {
    let stored = Stored::new().await;
    let delete = DeleteSourceSecret {
        idempotency_key: Uuid::now_v7(),
        source_id: stored.source_id,
    };
    call(&stored.peer, delete).await.unwrap();
    let put = stored.put(stored_config(), stored_destination());
    assert_eq!(
        failure_code(call(&stored.peer, put).await),
        "source_deleted"
    );
    assert!(!stored.is_stored());
}

#[tokio::test]
async fn settings_need_declared_fields_without_secrets() {
    let stored = Stored::new().await;
    for config in [
        json!({ "password": "plain" }),
        json!({ "pwd": "plain" }),
        json!({ "invalid": true }),
        json!([]),
    ] {
        let check = CheckSourceConfig {
            project_id: stored.project_id,
            source_id: None,
            kind: "memory".to_owned(),
            config: config.clone(),
        };
        let code = failure_code(call(&stored.peer, check).await);
        assert_eq!(code, "source_config_invalid", "{config}");
    }
}

/// No AI program: these tests are about data sources.
fn agents(layout: &DataLayout) -> Arc<Agents> {
    let chats = Chats::open(layout).unwrap();
    let limits = TurnLimits::default();
    Arc::new(Agents::new(layout.clone(), chats, limits, Vec::new()))
}
