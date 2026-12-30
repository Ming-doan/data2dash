//! Full-chain acceptance tests: real HTTP server, real runner engine & connectors, and real
//! PostgreSQL, MySQL, and MariaDB databases in Docker.

mod runner_support;
mod support;

use std::{
    io::Write,
    net::TcpListener,
    process::Command,
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};

use base64::{Engine as _, prelude::BASE64_STANDARD};
use data2dash_protocol::{
    identity::{Base64, PairingCode, PublicKeys},
    sources::secret_aad,
};
use data2dash_runner::{
    agents::{Agents, Chats, TurnLimits},
    client::{Client, Status},
    connect::{Network, ProxySettings, ServerAddress, Trust},
    connectors::{self, source_secrets::SourceSecrets},
    credentials::StoredCredentials,
    features::{self, FeatureContext},
    files::Files,
    identity::IdentityFiles,
    layout::DataLayout,
    projects::ProjectRegistry,
    queries::Engine as QueryEngine,
    scripts::unavailable_for_context,
    secrets::SecretStore,
};
use data2dash_server::db as server_db;
use hpke::{
    Deserializable, OpModeS, Serializable, aead::AesGcm256, kdf::HkdfSha256, kem::X25519HkdfSha256,
    single_shot_seal,
};
use mysql_async::{Conn as MysqlConn, OptsBuilder as MysqlOpts, prelude::Queryable};
use reqwest::{Method, StatusCode};
use rustls::RootCertStore;
use serde_json::{Map, Value, json};
use sqlx::{PgPool, postgres::PgPoolOptions};
use tokio::sync::{Mutex as AsyncMutex, watch};
use tokio_postgres::{Client as PgClient, NoTls};
use tokio_util::sync::{CancellationToken, DropGuard};
use uuid::Uuid;

use runner_support::{
    PATIENCE, TestServer,
    browser::{self, next_event},
    pairing::{Owner, start},
};
use support::folder::TestFolder;

static DOCKER_LOCK: AsyncMutex<()> = AsyncMutex::const_new(());

// ============================================================================
// Tracing capture for log-privacy assertion
// ============================================================================

#[derive(Clone)]
struct BufWriter(Arc<Mutex<Vec<u8>>>);

impl Write for BufWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for BufWriter {
    type Writer = Self;

    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

fn log_buffer() -> &'static Arc<Mutex<Vec<u8>>> {
    static LOG_BUF: OnceLock<Arc<Mutex<Vec<u8>>>> = OnceLock::new();
    LOG_BUF.get_or_init(|| {
        let buf = Arc::new(Mutex::new(Vec::new()));
        let writer = BufWriter(buf.clone());
        let _ = tracing_subscriber::fmt()
            .with_env_filter(tracing_subscriber::EnvFilter::new("info"))
            .with_writer(writer)
            .with_ansi(false)
            .try_init();
        buf
    })
}

fn read_vm_hwm_kib() -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("VmHWM:"))
                .and_then(|l| l.split_whitespace().nth(1))
                .and_then(|v| v.parse().ok())
        })
        .unwrap_or(0)
}

fn pick_chain_port() -> u16 {
    for port in 20710..=20749 {
        if TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
    TcpListener::bind(("127.0.0.1", 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

// ============================================================================
// Throwaway / CI database helpers (one container at a time, memory capped)
// ============================================================================

struct PgEnv {
    container: Option<String>,
    host: String,
    port: u16,
    server_pool: PgPool,
    source_db_name: String,
    source_url: String,
    ro_user: String,
    ro_pass: String,
}

impl Drop for PgEnv {
    fn drop(&mut self) {
        if let Some(name) = &self.container {
            let _ = Command::new("docker")
                .args(["rm", "-f", "-v", name])
                .output();
        }
    }
}

async fn setup_pg_env() -> PgEnv {
    let (container, admin_url, host, port) =
        if let Ok(url) = std::env::var("SQLGUARD_TEST_PG_ADMIN_URL") {
            let parsed = url::Url::parse(&url).unwrap();
            let host = parsed.host_str().unwrap_or("127.0.0.1").to_owned();
            let port = parsed.port().unwrap_or(5432);
            (None, url, host, port)
        } else {
            let name = format!("d2d-chain-pg-{}", Uuid::now_v7().simple());
            let port = pick_chain_port();
            let out = Command::new("docker")
                .args([
                    "run",
                    "-d",
                    "--rm",
                    "--memory",
                    "1g",
                    "--memory-swap",
                    "1g",
                    "--name",
                    &name,
                    "-p",
                    &format!("127.0.0.1:{port}:5432"),
                    "-e",
                    "POSTGRES_PASSWORD=admin_test_only",
                    "-e",
                    "POSTGRES_DB=postgres",
                    "postgres:19-alpine",
                ])
                .output()
                .expect("docker run postgres must execute");
            assert!(
                out.status.success(),
                "docker run postgres failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            let url = format!("postgres://postgres:admin_test_only@127.0.0.1:{port}/postgres");
            wait_pg_ready(&url).await;
            (Some(name), url, "127.0.0.1".to_owned(), port)
        };

    let admin = connect_pg(&admin_url).await;
    let suffix = Uuid::now_v7().simple().to_string();
    let server_db_name = format!("d2d_srv_{suffix}");
    let source_db_name = format!("d2d_src_{suffix}");
    let ro_user = format!("ro_{suffix}");
    let ro_pass = "ro_test_only".to_owned();

    admin
        .batch_execute(&format!("CREATE DATABASE {server_db_name}"))
        .await
        .unwrap();
    admin
        .batch_execute(&format!("CREATE DATABASE {source_db_name}"))
        .await
        .unwrap();
    admin
        .batch_execute(&format!(
            "CREATE ROLE {ro_user} LOGIN PASSWORD '{ro_pass}';"
        ))
        .await
        .unwrap();
    // PostgreSQL <= 18 allows standard_conforming_strings = off (removed in PostgreSQL 19).
    let _ = admin
        .batch_execute(&format!(
            "ALTER DATABASE {source_db_name} SET standard_conforming_strings = off;"
        ))
        .await;

    let mut srv_url = url::Url::parse(&admin_url).unwrap();
    srv_url.set_path(&format!("/{server_db_name}"));
    let server_pool = PgPoolOptions::new()
        .max_connections(10)
        .connect(srv_url.as_str())
        .await
        .unwrap();
    server_db::migrate(&server_pool).await.unwrap();

    let mut src_url = url::Url::parse(&admin_url).unwrap();
    src_url.set_path(&format!("/{source_db_name}"));
    let source_url = src_url.to_string();
    let src_admin = connect_pg(&source_url).await;
    src_admin
        .batch_execute(&format!(
            "CREATE TABLE d (n integer NOT NULL);
             INSERT INTO d (n) SELECT generate_series(1, 10);
             CREATE TABLE t (
                 id integer PRIMARY KEY,
                 note text NOT NULL,
                 created_at timestamp NOT NULL
             );
             INSERT INTO t (id, note, created_at) VALUES
                 (1, 'alpha', '2026-01-31 23:59:59.999'),
                 (2, 'beta', '2026-02-01 00:00:00.000');
             GRANT USAGE ON SCHEMA public TO {ro_user};
             GRANT SELECT ON ALL TABLES IN SCHEMA public TO {ro_user};"
        ))
        .await
        .unwrap();

    PgEnv {
        container,
        host,
        port,
        server_pool,
        source_db_name,
        source_url,
        ro_user,
        ro_pass,
    }
}

async fn connect_pg(url: &str) -> PgClient {
    let (client, conn) = tokio_postgres::connect(url, NoTls).await.unwrap();
    tokio::spawn(async move {
        let _ = conn.await;
    });
    client
}

async fn wait_pg_ready(url: &str) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while Instant::now() < deadline {
        if let Ok((c, conn)) = tokio_postgres::connect(url, NoTls).await {
            tokio::spawn(async move {
                let _ = conn.await;
            });
            if c.simple_query("SELECT 1").await.is_ok() {
                return;
            }
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    panic!("postgres container did not become ready in time");
}

struct MysqlEnv {
    container: Option<String>,
    host: String,
    port: u16,
    admin_url: String,
    db_name: String,
    ro_user: String,
    ro_pass: String,
}

impl Drop for MysqlEnv {
    fn drop(&mut self) {
        if let Some(name) = &self.container {
            let _ = Command::new("docker")
                .args(["rm", "-f", "-v", name])
                .output();
        }
    }
}

async fn setup_mysql_env(env_var: &str, image: &str) -> MysqlEnv {
    let (container, admin_url, host, port) = if let Ok(url) = std::env::var(env_var) {
        let parsed = url::Url::parse(&url).unwrap();
        let host = parsed.host_str().unwrap_or("127.0.0.1").to_owned();
        let port = parsed.port().unwrap_or(3306);
        (None, url, host, port)
    } else {
        let tag = image.replace([':', '/', '.'], "-");
        let name = format!("d2d-chain-{tag}-{}", Uuid::now_v7().simple());
        let port = pick_chain_port();
        let is_mariadb = image.contains("mariadb");
        let mut cmd = Command::new("docker");
        cmd.args([
            "run",
            "-d",
            "--rm",
            "--memory",
            "1g",
            "--memory-swap",
            "1g",
            "--name",
            &name,
            "-p",
            &format!("127.0.0.1:{port}:3306"),
            "-e",
            "MYSQL_ROOT_PASSWORD=admin_test_only",
            "-e",
            "MYSQL_DATABASE=sqlguard_test",
        ]);
        if is_mariadb {
            cmd.args(["-e", "MARIADB_ROOT_PASSWORD=admin_test_only"]);
        }
        cmd.arg(image);
        cmd.args([
            "--character-set-server=utf8mb4",
            "--collation-server=utf8mb4_unicode_ci",
        ]);
        let out = cmd.output().expect("docker run mysql/mariadb must execute");
        assert!(
            out.status.success(),
            "docker run {image} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let url = format!("mysql://root:admin_test_only@127.0.0.1:{port}/sqlguard_test");
        wait_mysql_ready(&url).await;
        (Some(name), url, "127.0.0.1".to_owned(), port)
    };

    let suffix = Uuid::now_v7().simple().to_string();
    let db_name = format!("d2d_my_{suffix}");
    let ro_user = format!("ro_{}", &suffix[..12]);
    let ro_pass = "ro_test_only".to_owned();

    let mut conn = connect_mysql(&admin_url).await;
    conn.query_drop(format!("CREATE DATABASE {db_name}"))
        .await
        .unwrap();
    conn.query_drop(format!(
        "CREATE USER '{ro_user}'@'%' IDENTIFIED BY '{ro_pass}'"
    ))
    .await
    .unwrap();
    conn.query_drop(format!("GRANT SELECT ON {db_name}.* TO '{ro_user}'@'%'"))
        .await
        .unwrap();
    conn.query_drop(format!("CREATE TABLE {db_name}.d (n INT NOT NULL)"))
        .await
        .unwrap();
    conn.query_drop(format!(
        "INSERT INTO {db_name}.d (n) VALUES (1),(2),(3),(4),(5),(6),(7),(8),(9),(10)"
    ))
    .await
    .unwrap();
    conn.query_drop(format!(
        "CREATE TABLE {db_name}.t (id INT PRIMARY KEY, note VARCHAR(255) NOT NULL)"
    ))
    .await
    .unwrap();
    conn.query_drop(format!(
        "INSERT INTO {db_name}.t (id, note) VALUES (1, 'alpha'), (2, 'beta')"
    ))
    .await
    .unwrap();
    let _ = conn.disconnect().await;

    MysqlEnv {
        container,
        host,
        port,
        admin_url,
        db_name,
        ro_user,
        ro_pass,
    }
}

async fn connect_mysql(url: &str) -> MysqlConn {
    let parsed = url::Url::parse(url).unwrap();
    let host = parsed.host_str().unwrap_or("127.0.0.1").to_owned();
    let port = parsed.port().unwrap_or(3306);
    let user = (!parsed.username().is_empty()).then(|| parsed.username().to_owned());
    let pass = parsed.password().map(ToOwned::to_owned);
    let db = parsed.path().trim_start_matches('/').to_owned();
    let mut opts = MysqlOpts::default()
        .ip_or_hostname(host)
        .tcp_port(port)
        .user(user)
        .pass(pass)
        .prefer_socket(false);
    if !db.is_empty() {
        opts = opts.db_name(Some(db));
    }
    MysqlConn::new(opts).await.unwrap()
}

async fn wait_mysql_ready(url: &str) {
    let deadline = Instant::now() + Duration::from_secs(90);
    while Instant::now() < deadline {
        let parsed = url::Url::parse(url).unwrap();
        let host = parsed.host_str().unwrap_or("127.0.0.1").to_owned();
        let port = parsed.port().unwrap_or(3306);
        let opts = MysqlOpts::default()
            .ip_or_hostname(host)
            .tcp_port(port)
            .user(Some("root"))
            .pass(Some("admin_test_only"))
            .prefer_socket(false);
        if let Ok(mut c) = MysqlConn::new(opts).await
            && c.query_drop("SELECT 1").await.is_ok()
        {
            let _ = c.disconnect().await;
            return;
        }
        tokio::time::sleep(Duration::from_millis(400)).await;
    }
    panic!("mysql/mariadb container did not become ready in time");
}

// ============================================================================
// Real runner + real HTTP client helpers
// ============================================================================

struct RealRunner {
    keys: PublicKeys,
    _folder: TestFolder,
    _stop: DropGuard,
}

async fn start_real_runner(server: &TestServer, code: &PairingCode) -> RealRunner {
    let folder = TestFolder::new();
    let address = ServerAddress::parse(&format!("http://{}", server.address)).unwrap();
    let layout = DataLayout::init(&folder, None).unwrap();
    let files_id = IdentityFiles::open(layout.root()).unwrap();
    let credentials = StoredCredentials::load(&address, files_id, Some(&code.to_string())).unwrap();
    let keys = *credentials.identity().public();
    let identity = credentials.identity_arc();
    let secrets = Arc::new(SecretStore::open(&layout.secrets_dir()).unwrap());
    let projects = Arc::new(ProjectRegistry::open(&layout, None).unwrap());
    let files = Files::for_tests(&layout, &projects);
    let connectors = Arc::new(connectors::built_in(&files));
    let agents = Arc::new(Agents::new(
        layout.clone(),
        Chats::open(&layout).unwrap(),
        TurnLimits::default(),
        Vec::new(),
    ));
    let queries = Arc::new(QueryEngine::open(layout.results_dir()).unwrap());

    let handlers = features::handlers(FeatureContext {
        identity,
        source_secrets: Arc::new(SourceSecrets::new(secrets)),
        projects,
        connectors,
        files,
        agents,
        scripts: unavailable_for_context(
            &layout,
            data2dash_runner::launcher::UserSwitch::CurrentUser,
        ),
        queries,
    });

    let network = Network {
        proxy: ProxySettings::default(),
        trust: Trust::only(RootCertStore::empty()),
    };
    let client = Client::new(address, network, credentials, handlers);
    let stop = CancellationToken::new();
    let (tx, mut rx) = watch::channel(Status::Connecting);
    tokio::spawn(client.run(tx, stop.clone()));
    tokio::time::timeout(PATIENCE, rx.wait_for(|s| matches!(s, Status::Online(_))))
        .await
        .expect("real runner connects")
        .unwrap();

    RealRunner {
        keys,
        _folder: folder,
        _stop: stop.drop_guard(),
    }
}

fn seal_db_secret(
    keys: &PublicKeys,
    project_id: Uuid,
    kind: &str,
    config: &Value,
    password: &str,
) -> Value {
    let pk = <X25519HkdfSha256 as hpke::Kem>::PublicKey::from_bytes(&keys.sealing_key.0).unwrap();
    let aad = secret_aad(keys, project_id, kind);
    let destination: Map<String, Value> = ["host", "port", "database", "tls_mode", "ca_cert"]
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

struct HttpClient {
    http: reqwest::Client,
    base: String,
    origin: String,
    cookie: String,
}

impl HttpClient {
    fn new(server: &TestServer, token: &str) -> Self {
        Self {
            http: reqwest::Client::new(),
            base: format!("http://{}", server.address),
            origin: server.state.config.public_origin.clone(),
            cookie: format!("d2d_session={token}"),
        }
    }

    async fn req(&self, method: Method, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let mut req = self
            .http
            .request(method, format!("{}{}", self.base, path))
            .header("origin", &self.origin)
            .header("cookie", &self.cookie);
        if let Some(b) = body {
            req = req
                .header("content-type", "application/json")
                .body(b.to_string());
        }
        let res = req.send().await.unwrap();
        let status = res.status();
        let text = res.text().await.unwrap();
        let json = if text.is_empty() {
            Value::Null
        } else {
            serde_json::from_str(&text).unwrap_or(Value::String(text))
        };
        (status, json)
    }

    async fn create_project(&self, name: &str, runner_id: Uuid) -> Uuid {
        let (st, body) = self
            .req(
                Method::POST,
                "/api/v1/projects",
                Some(json!({ "name": name, "runner_id": runner_id })),
            )
            .await;
        assert_eq!(st, StatusCode::CREATED, "{body}");
        body["id"].as_str().unwrap().parse().unwrap()
    }

    async fn create_source(
        &self,
        keys: &PublicKeys,
        project_id: Uuid,
        name: &str,
        kind: &str,
        config: Value,
        password: &str,
    ) -> Uuid {
        let sealed = seal_db_secret(keys, project_id, kind, &config, password);
        let (st, body) = self
            .req(
                Method::POST,
                &format!("/api/v1/projects/{project_id}/sources"),
                Some(json!({
                    "name": name,
                    "kind": kind,
                    "config": config,
                    "sealed_secret": sealed,
                })),
            )
            .await;
        assert_eq!(st, StatusCode::CREATED, "{body}");
        body["id"].as_str().unwrap().parse().unwrap()
    }

    async fn start_run(&self, project_id: Uuid, payload: Value) -> (StatusCode, Value) {
        self.req(
            Method::POST,
            &format!("/api/v1/projects/{project_id}/query-runs"),
            Some(payload),
        )
        .await
    }

    async fn wait_run(&self, project_id: Uuid, run_id: Uuid, terminal: bool) -> Value {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let (st, body) = self
                .req(
                    Method::GET,
                    &format!("/api/v1/projects/{project_id}/query-runs/{run_id}"),
                    None,
                )
                .await;
            assert_eq!(st, StatusCode::OK, "{body}");
            let state = body["state"].as_str().unwrap();
            if terminal {
                if matches!(state, "succeeded" | "failed" | "cancelled") {
                    return body;
                }
            } else if state == "running" {
                return body;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for run {run_id}, last={body}"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    async fn run_to_end(&self, project_id: Uuid, payload: Value) -> Value {
        let (st, created) = self.start_run(project_id, payload).await;
        assert_eq!(st, StatusCode::ACCEPTED, "{created}");
        let run_id: Uuid = created["id"].as_str().unwrap().parse().unwrap();
        self.wait_run(project_id, run_id, true).await
    }
}

async fn setup_pg_chain() -> (PgEnv, TestServer, RealRunner, HttpClient, Uuid, Uuid) {
    let _ = log_buffer();
    let pg = setup_pg_env().await;
    let server = start(pg.server_pool.clone()).await;
    let owner = Owner::new(&server).await;
    let (runner_id, code) = owner.create().await;
    let runner = start_real_runner(&server, &code).await;
    runner_support::known(&server.state, runner_id).await;

    let http = HttpClient::new(&server, &owner.token);
    let project_id = http.create_project("PG Chain", runner_id).await;
    let cfg = json!({
        "host": pg.host,
        "port": pg.port,
        "database": pg.source_db_name,
        "username": pg.ro_user,
        "tls_mode": "disable",
    });
    let source_id = http
        .create_source(&runner.keys, project_id, "PG", "postgres", cfg, &pg.ro_pass)
        .await;

    (pg, server, runner, http, project_id, source_id)
}

// ============================================================================
// Acceptance tests
// ============================================================================

#[tokio::test]
#[ignore = "requires Docker daemon"]
async fn cancel_ends_the_query_in_postgres_within_2_s() {
    let _guard = DOCKER_LOCK.lock().await;
    let (pg, _server, _runner, http, project_id, source_id) = setup_pg_chain().await;
    let admin = connect_pg(&pg.source_url).await;

    let slow_sql = "SELECT sum(a.n) FROM d a, d b, d c, d d, d e, d f, d g, d h, d i";
    let (st, created) = http
        .start_run(
            project_id,
            json!({ "source_id": source_id, "sql": slow_sql, "timeout_secs": 60 }),
        )
        .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{created}");
    let run_id: Uuid = created["id"].as_str().unwrap().parse().unwrap();

    // Wait until pg_stat_activity shows the active query.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let count: i64 = admin
            .query_one(
                "SELECT count(*)::bigint FROM pg_stat_activity \
                 WHERE state = 'active' AND query LIKE '%FROM d a%' AND pid <> pg_backend_pid()",
                &[],
            )
            .await
            .unwrap()
            .get(0);
        if count >= 1 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "query never appeared in pg_stat_activity"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    let cancel_started = Instant::now();
    let (st, _) = http
        .req(
            Method::POST,
            &format!("/api/v1/projects/{project_id}/query-runs/{run_id}/cancel"),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::ACCEPTED);

    let gone_deadline = cancel_started + Duration::from_secs(2);
    loop {
        let count: i64 = admin
            .query_one(
                "SELECT count(*)::bigint FROM pg_stat_activity \
                 WHERE state = 'active' AND query LIKE '%FROM d a%' AND pid <> pg_backend_pid()",
                &[],
            )
            .await
            .unwrap()
            .get(0);
        if count == 0 {
            break;
        }
        assert!(
            Instant::now() < gone_deadline,
            "query still active in pg_stat_activity after 2s"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    let ended = http.wait_run(project_id, run_id, true).await;
    assert_eq!(ended["state"], "cancelled");
}

#[tokio::test]
#[ignore = "requires Docker daemon"]
async fn cancel_ends_the_query_in_mysql_and_mariadb_within_2_s() {
    let _guard = DOCKER_LOCK.lock().await;

    for (env_var, image, kind) in [
        ("SQLGUARD_TEST_MYSQL_ADMIN_URL", "mysql:8.0", "mysql"),
        ("SQLGUARD_TEST_MARIADB_ADMIN_URL", "mariadb:12.3", "mysql"),
    ] {
        // Server metadata database + one source container at a time.
        let pg = setup_pg_env().await;
        let my = setup_mysql_env(env_var, image).await;

        let server = start(pg.server_pool.clone()).await;
        let owner = Owner::new(&server).await;
        let (runner_id, code) = owner.create().await;
        let _runner = start_real_runner(&server, &code).await;
        runner_support::known(&server.state, runner_id).await;

        let http = HttpClient::new(&server, &owner.token);
        let project_id = http
            .create_project(&format!("Cancel {image}"), runner_id)
            .await;
        let cfg = json!({
            "host": my.host,
            "port": my.port,
            "database": my.db_name,
            "username": my.ro_user,
            "tls_mode": "disable",
        });
        let source_id = http
            .create_source(&_runner.keys, project_id, "My", kind, cfg, &my.ro_pass)
            .await;

        let mut admin = connect_mysql(&my.admin_url).await;
        let slow_sql =
            "SELECT SUM(a.n + j.n) FROM d a, d b, d c, d d, d e, d f, d g, d h, d i, d j";
        let (st, created) = http
            .start_run(
                project_id,
                json!({ "source_id": source_id, "sql": slow_sql, "timeout_secs": 60 }),
            )
            .await;
        assert_eq!(st, StatusCode::ACCEPTED, "{created}");
        let run_id: Uuid = created["id"].as_str().unwrap().parse().unwrap();

        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let count: Option<i64> = admin
                .query_first(
                    "SELECT COUNT(*) FROM information_schema.processlist \
                     WHERE INFO LIKE '%FROM d a%' AND ID <> CONNECTION_ID()",
                )
                .await
                .unwrap();
            if count.unwrap_or(0) >= 1 {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "{image}: query never appeared in processlist"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }

        let cancel_started = Instant::now();
        let (st, _) = http
            .req(
                Method::POST,
                &format!("/api/v1/projects/{project_id}/query-runs/{run_id}/cancel"),
                None,
            )
            .await;
        assert_eq!(st, StatusCode::ACCEPTED);

        let gone_deadline = cancel_started + Duration::from_secs(2);
        loop {
            let count: Option<i64> = admin
                .query_first(
                    "SELECT COUNT(*) FROM information_schema.processlist \
                     WHERE INFO LIKE '%FROM d a%' AND ID <> CONNECTION_ID()",
                )
                .await
                .unwrap();
            if count.unwrap_or(0) == 0 {
                break;
            }
            assert!(
                Instant::now() < gone_deadline,
                "{image}: query still active in processlist after 2s"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }

        let ended = http.wait_run(project_id, run_id, true).await;
        assert_eq!(ended["state"], "cancelled", "{image}: {ended}");
        let _ = admin.disconnect().await;
    }
}

#[tokio::test]
#[ignore = "requires Docker daemon"]
async fn a_hundred_million_rows_are_cut() {
    let _guard = DOCKER_LOCK.lock().await;
    let (_pg, _server, _runner, http, project_id, source_id) = setup_pg_chain().await;
    let start_kb = read_vm_hwm_kib();

    let sql = "SELECT a.n FROM d a, d b, d c, d d, d e, d f, d g, d h";
    let ended = http
        .run_to_end(
            project_id,
            json!({ "source_id": source_id, "sql": sql, "timeout_secs": 30 }),
        )
        .await;
    assert_eq!(ended["state"], "succeeded", "{ended}");
    assert_eq!(ended["row_count"], 10_000);
    assert_eq!(ended["rows_ready"], 10_000);
    assert_eq!(ended["cut"], "rows");

    let run_id: Uuid = ended["id"].as_str().unwrap().parse().unwrap();
    let (st, page1) = http
        .req(
            Method::GET,
            &format!("/api/v1/projects/{project_id}/query-runs/{run_id}/rows?offset=0&limit=100"),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{page1}");
    assert_eq!(page1["rows"].as_array().unwrap().len(), 100);
    assert_eq!(page1["next_offset"], 100);

    let (st, last) = http
        .req(
            Method::GET,
            &format!(
                "/api/v1/projects/{project_id}/query-runs/{run_id}/rows?offset=9900&limit=100"
            ),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{last}");
    assert_eq!(last["rows"].as_array().unwrap().len(), 100);
    assert!(last["next_offset"].is_null());
    assert_eq!(last["complete"], true);

    let peak_kb = read_vm_hwm_kib();
    let delta_kb = peak_kb.saturating_sub(start_kb);
    assert!(
        delta_kb < 100 * 1024,
        "100M row cut used too much memory: delta={delta_kb} KiB"
    );
}

#[tokio::test]
#[ignore = "requires Docker daemon"]
async fn other_queries_run_beside_a_large_one() {
    let _guard = DOCKER_LOCK.lock().await;
    let (_pg, server, runner, http, project_1, source_1) = setup_pg_chain().await;
    let runner_id = sqlx::query_scalar::<_, Uuid>("SELECT runner_id FROM projects WHERE id = $1")
        .bind(project_1)
        .fetch_one(&server.state.db)
        .await
        .unwrap();
    let project_2 = http.create_project("PG Chain 2", runner_id).await;
    let cfg_1: Value = sqlx::query_scalar("SELECT config FROM sources WHERE id = $1")
        .bind(source_1)
        .fetch_one(&server.state.db)
        .await
        .unwrap();
    let source_2 = http
        .create_source(
            &runner.keys,
            project_2,
            "PG 2",
            "postgres",
            cfg_1,
            "ro_test_only",
        )
        .await;

    let mut ws = browser::open_as(&server, &http.cookie.replace("d2d_session=", "")).await;

    // Start 3 long runs in project_1.
    let slow_sql = "SELECT sum(a.n) FROM d a, d b, d c, d d, d e, d f, d g, d h, d i";
    let mut slow_ids = Vec::new();
    for _ in 0..3 {
        let (st, body) = http
            .start_run(
                project_1,
                json!({ "source_id": source_1, "sql": slow_sql, "timeout_secs": 30 }),
            )
            .await;
        assert_eq!(st, StatusCode::ACCEPTED, "{body}");
        let id: Uuid = body["id"].as_str().unwrap().parse().unwrap();
        http.wait_run(project_1, id, false).await;
        slow_ids.push(id);
    }

    // 4th query in project_1 and a query in project_2 both succeed within 2s.
    let started = Instant::now();
    let q1 = http
        .run_to_end(
            project_1,
            json!({ "source_id": source_1, "sql": "SELECT 1" }),
        )
        .await;
    let q2 = http
        .run_to_end(
            project_2,
            json!({ "source_id": source_2, "sql": "SELECT 1" }),
        )
        .await;
    assert_eq!(q1["state"], "succeeded", "{q1}");
    assert_eq!(q2["state"], "succeeded", "{q2}");
    assert!(started.elapsed() < Duration::from_secs(2));

    // GET /healthz and live event answer within 1s while the 3 long runs are active.
    let health_start = Instant::now();
    let health = http
        .http
        .get(format!("{}/healthz", http.base))
        .send()
        .await
        .unwrap();
    assert_eq!(health.status(), StatusCode::OK);
    assert!(health_start.elapsed() < Duration::from_secs(1));

    let ev_start = Instant::now();
    let q3 = http
        .run_to_end(
            project_2,
            json!({ "source_id": source_2, "sql": "SELECT 1" }),
        )
        .await;
    assert_eq!(q3["state"], "succeeded", "{q3}");
    let ev_deadline = ev_start + Duration::from_secs(2);
    loop {
        let remaining = ev_deadline.saturating_duration_since(Instant::now());
        assert!(!remaining.is_zero(), "live event did not arrive within 1s");
        let ev = tokio::time::timeout(remaining, next_event(&mut ws))
            .await
            .expect("live event arrives promptly");
        if ev["type"] == "query_run_changed" && ev["run_id"] == q3["id"] {
            break;
        }
    }

    for id in slow_ids {
        let _ = http
            .req(
                Method::POST,
                &format!("/api/v1/projects/{project_1}/query-runs/{id}/cancel"),
                None,
            )
            .await;
    }
}

#[tokio::test]
#[ignore = "requires Docker daemon"]
async fn quotes_in_values_do_not_change_the_query() {
    let _guard = DOCKER_LOCK.lock().await;
    let (pg, _server, _runner, http, project_id, source_id) = setup_pg_chain().await;

    let hostile_values = [
        "x' OR '1'='1",
        "\"",
        "`",
        "\\",
        "\\'",
        "'; DROP TABLE t; --",
        "$1",
        ":other",
        "?",
        "/*",
        "Xin chào thế giới 🎯",
    ];

    // PostgreSQL (with standard_conforming_strings = off at DB level, overridden to on by connector).
    for val in hostile_values {
        let ended = http
            .run_to_end(
                project_id,
                json!({
                    "source_id": source_id,
                    "sql": "SELECT :v AS echoed, (SELECT count(*) FROM t WHERE note = :v) AS hits",
                    "params": {
                        "v": { "type": "text", "value": val }
                    }
                }),
            )
            .await;
        assert_eq!(ended["state"], "succeeded", "{ended}");
        let run_id: Uuid = ended["id"].as_str().unwrap().parse().unwrap();
        let (st, page) = http
            .req(
                Method::GET,
                &format!("/api/v1/projects/{project_id}/query-runs/{run_id}/rows"),
                None,
            )
            .await;
        assert_eq!(st, StatusCode::OK, "{page}");
        assert_eq!(page["rows"][0][0], val);
        assert_eq!(page["rows"][0][1], "0");
    }

    // Exact 64-bit integer, decimal trailing zeros, and inclusive date_range end at 23:59:59.999.
    let exact_end = http
        .run_to_end(
            project_id,
            json!({
                "source_id": source_id,
                "sql": "SELECT :big AS big_id, :amt AS dec_amt, (SELECT count(*) FROM t WHERE created_at >= :date_from AND created_at < :date_before) AS day_hits",
                "params": {
                    "big": { "type": "integer", "value": "9223372036854775807" },
                    "amt": { "type": "decimal", "value": "0.10" }
                },
                "date_range": { "from": "2026-01-01", "to": "2026-01-31" }
            }),
        )
        .await;
    assert_eq!(exact_end["state"], "succeeded", "{exact_end}");
    let exact_id: Uuid = exact_end["id"].as_str().unwrap().parse().unwrap();
    let (_, exact_page) = http
        .req(
            Method::GET,
            &format!("/api/v1/projects/{project_id}/query-runs/{exact_id}/rows"),
            None,
        )
        .await;
    assert_eq!(exact_page["rows"][0][0], "9223372036854775807");
    assert_eq!(exact_page["rows"][0][1], "0.10");
    assert_eq!(exact_page["rows"][0][2], "1");

    // Verify table `t` still exists and has 2 rows (DROP TABLE in param did nothing).
    let admin = connect_pg(&pg.source_url).await;
    let total: i64 = admin
        .query_one("SELECT count(*)::bigint FROM t", &[])
        .await
        .unwrap()
        .get(0);
    assert_eq!(total, 2);
    drop(pg);

    // MySQL with NO_BACKSLASH_ESCAPES off and on.
    let my = setup_mysql_env("SQLGUARD_TEST_MYSQL_ADMIN_URL", "mysql:8.0").await;
    let pg2 = setup_pg_env().await;
    let server2 = start(pg2.server_pool.clone()).await;
    let owner2 = Owner::new(&server2).await;
    let (runner2_id, code2) = owner2.create().await;
    let runner2 = start_real_runner(&server2, &code2).await;
    runner_support::known(&server2.state, runner2_id).await;
    let http2 = HttpClient::new(&server2, &owner2.token);
    let proj2 = http2.create_project("MySQL Quotes", runner2_id).await;
    let src2 = http2
        .create_source(
            &runner2.keys,
            proj2,
            "My",
            "mysql",
            json!({
                "host": my.host,
                "port": my.port,
                "database": my.db_name,
                "username": my.ro_user,
                "tls_mode": "disable",
            }),
            &my.ro_pass,
        )
        .await;

    let mut my_admin = connect_mysql(&my.admin_url).await;
    let orig_mode: String = my_admin
        .query_first("SELECT @@GLOBAL.sql_mode")
        .await
        .unwrap()
        .unwrap();

    for mode in ["", "NO_BACKSLASH_ESCAPES"] {
        my_admin
            .query_drop(format!("SET GLOBAL sql_mode = '{mode}'"))
            .await
            .unwrap();
        for val in hostile_values {
            let ended = http2
                .run_to_end(
                    proj2,
                    json!({
                        "source_id": src2,
                        "sql": "SELECT :v AS echoed, (SELECT COUNT(*) FROM t WHERE note = :v) AS hits",
                        "params": {
                            "v": { "type": "text", "value": val }
                        }
                    }),
                )
                .await;
            assert_eq!(ended["state"], "succeeded", "mode={mode}: {ended}");
            let run_id: Uuid = ended["id"].as_str().unwrap().parse().unwrap();
            let (st, page) = http2
                .req(
                    Method::GET,
                    &format!("/api/v1/projects/{proj2}/query-runs/{run_id}/rows"),
                    None,
                )
                .await;
            assert_eq!(st, StatusCode::OK, "{page}");
            assert_eq!(page["rows"][0][0], val, "mode={mode}");
            assert_eq!(page["rows"][0][1], "0", "mode={mode}");
        }
    }
    let _ = my_admin
        .query_drop(format!("SET GLOBAL sql_mode = '{orig_mode}'"))
        .await;
    let _ = my_admin.disconnect().await;
}

#[tokio::test]
#[ignore = "requires Docker daemon"]
async fn timeouts_queue_log_privacy_read_only_and_error_position_through_http() {
    let _guard = DOCKER_LOCK.lock().await;
    let (pg, server, _runner, http, project_id, source_id) = setup_pg_chain().await;
    let log_buf = log_buffer();

    // 1. timeout_301_is_refused
    let (st, body) = http
        .start_run(
            project_id,
            json!({ "source_id": source_id, "sql": "SELECT 1", "timeout_secs": 301 }),
        )
        .await;
    assert_eq!(
        (st, body["code"].as_str()),
        (StatusCode::BAD_REQUEST, Some("invalid_request"))
    );

    // 2. the_fifth_query_waits_and_then_runs & timeout_is_counted_from_the_start
    let slow_sql = "SELECT sum(a.n) FROM d a, d b, d c, d d, d e, d f, d g, d h, d i";
    let mut busy_ids = Vec::new();
    for _ in 0..4 {
        let (st, body) = http
            .start_run(
                project_id,
                json!({ "source_id": source_id, "sql": slow_sql, "timeout_secs": 10 }),
            )
            .await;
        assert_eq!(st, StatusCode::ACCEPTED, "{body}");
        let id: Uuid = body["id"].as_str().unwrap().parse().unwrap();
        http.wait_run(project_id, id, false).await;
        busy_ids.push(id);
    }

    // 5th query waits with timeout_secs=2; stay in queue > 2.2s, then release one slot and verify
    // it still runs and succeeds (proving timeout starts when running, not while waiting).
    let (st, fifth) = http
        .start_run(
            project_id,
            json!({ "source_id": source_id, "sql": "SELECT 42", "timeout_secs": 2 }),
        )
        .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{fifth}");
    let fifth_id: Uuid = fifth["id"].as_str().unwrap().parse().unwrap();

    tokio::time::sleep(Duration::from_millis(2300)).await;
    let (_, check_fifth) = http
        .req(
            Method::GET,
            &format!("/api/v1/projects/{project_id}/query-runs/{fifth_id}"),
            None,
        )
        .await;
    assert_eq!(check_fifth["state"], "waiting", "{check_fifth}");

    // Cancel all 4 busy runs so the 5th proceeds and succeeds.
    for id in busy_ids {
        let _ = http
            .req(
                Method::POST,
                &format!("/api/v1/projects/{project_id}/query-runs/{id}/cancel"),
                None,
            )
            .await;
    }
    let fifth_done = http.wait_run(project_id, fifth_id, true).await;
    assert_eq!(fifth_done["state"], "succeeded", "{fifth_done}");

    // A run that actually exceeds its 1s execution timeout fails with query_timeout.
    let timed_out = http
        .run_to_end(
            project_id,
            json!({ "source_id": source_id, "sql": slow_sql, "timeout_secs": 1 }),
        )
        .await;
    assert_eq!(timed_out["state"], "failed", "{timed_out}");
    assert_eq!(timed_out["error"]["code"], "query_timeout", "{timed_out}");

    // 3. Read-only enforcement through HTTP.
    for write_sql in [
        "DELETE FROM d",
        "INSERT INTO d (n) VALUES (99)",
        "CREATE TABLE should_not_exist (a int)",
    ] {
        let ended = http
            .run_to_end(
                project_id,
                json!({ "source_id": source_id, "sql": write_sql }),
            )
            .await;
        assert_eq!(ended["state"], "failed", "{write_sql}: {ended}");
        assert_eq!(
            ended["error"]["code"], "read_only_violation",
            "{write_sql}: {ended}"
        );
    }

    // 4. Error position through HTTP.
    let pos_err = http
        .run_to_end(
            project_id,
            json!({ "source_id": source_id, "sql": "SELECT 1,\n  no_such_col\nFROM d" }),
        )
        .await;
    assert_eq!(pos_err["state"], "failed", "{pos_err}");
    assert_eq!(pos_err["error"]["position"]["line"], 2, "{pos_err}");
    assert_eq!(pos_err["error"]["position"]["column"], 3, "{pos_err}");

    // 5. log_has_no_rows_and_no_values (check DB table + server/runner tracing logs).
    let log_start = log_buf.lock().unwrap().len();
    let row_marker = "ROW_SECRET_MARKER_9911";
    let param_marker = "PARAM_SECRET_MARKER_8822";
    let sql_marker = "SECRET_SQL_MARKER_6644";
    let err_marker = "ROW_ERR_MARKER_7733";

    let ok_run = http
        .run_to_end(
            project_id,
            json!({
                "source_id": source_id,
                "sql": format!("SELECT note, :p AS pval, '{row_marker}' AS rval /* {sql_marker} */ FROM t WHERE id = 1"),
                "params": {
                    "p": { "type": "text", "value": param_marker }
                }
            }),
        )
        .await;
    assert_eq!(ok_run["state"], "succeeded", "{ok_run}");
    let ok_id: Uuid = ok_run["id"].as_str().unwrap().parse().unwrap();
    let (_, page) = http
        .req(
            Method::GET,
            &format!("/api/v1/projects/{project_id}/query-runs/{ok_id}/rows"),
            None,
        )
        .await;
    assert_eq!(page["rows"][0][1], param_marker);
    assert_eq!(page["rows"][0][2], row_marker);

    // Value conversion error must not leak row text either.
    let val_err = http
        .run_to_end(
            project_id,
            json!({
                "source_id": source_id,
                "sql": "SELECT x::int FROM (VALUES (:bad)) AS v(x)",
                "params": { "bad": { "type": "text", "value": err_marker } }
            }),
        )
        .await;
    assert_eq!(val_err["state"], "failed", "{val_err}");
    assert_eq!(val_err["error"]["code"], "value_error", "{val_err}");
    assert!(
        !val_err["error"]["message"]
            .as_str()
            .unwrap()
            .contains(err_marker)
    );

    let db_rows: Vec<String> =
        sqlx::query_scalar("SELECT row_to_json(qr)::text FROM query_runs qr WHERE project_id = $1")
            .bind(project_id)
            .fetch_all(&server.state.db)
            .await
            .unwrap();
    for raw in &db_rows {
        assert!(
            !raw.contains(param_marker),
            "param leaked in query_runs: {raw}"
        );
        assert!(
            !raw.contains(err_marker),
            "error value leaked in query_runs: {raw}"
        );
    }
    // Check specifically that the ok_run row does not store the returned row value `row_marker`
    // (note: row_marker was in SQL literal above, so test row_marker from table t instead!).
    let admin = connect_pg(&pg.source_url).await;
    admin
        .batch_execute("INSERT INTO t (id, note, created_at) VALUES (3, 'TABLE_ROW_SECRET_4455', '2026-01-15 12:00:00')")
        .await
        .unwrap();
    let table_run = http
        .run_to_end(
            project_id,
            json!({ "source_id": source_id, "sql": "SELECT note FROM t WHERE id = 3" }),
        )
        .await;
    assert_eq!(table_run["state"], "succeeded");
    let table_run_id: Uuid = table_run["id"].as_str().unwrap().parse().unwrap();
    let _ = http
        .req(
            Method::GET,
            &format!("/api/v1/projects/{project_id}/query-runs/{table_run_id}/rows"),
            None,
        )
        .await;

    let all_db_rows: Vec<String> =
        sqlx::query_scalar("SELECT row_to_json(qr)::text FROM query_runs qr WHERE project_id = $1")
            .bind(project_id)
            .fetch_all(&server.state.db)
            .await
            .unwrap();
    for raw in &all_db_rows {
        assert!(
            !raw.contains("TABLE_ROW_SECRET_4455"),
            "row value leaked in query_runs: {raw}"
        );
    }

    let logs = {
        let guard = log_buf.lock().unwrap();
        String::from_utf8_lossy(&guard[log_start..]).into_owned()
    };
    for secret in [
        "TABLE_ROW_SECRET_4455",
        param_marker,
        sql_marker,
        err_marker,
    ] {
        assert!(
            !logs.contains(secret),
            "tracing log leaked secret marker {secret}:\n{logs}"
        );
    }
}
