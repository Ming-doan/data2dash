//! Unit and Dockerized PostgreSQL 14 & 19 integration tests for the PostgreSQL connector.

use std::{
    collections::HashSet,
    net::TcpListener,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicU16, Ordering},
    time::{Duration, Instant},
};

use data2dash_protocol::sources::{
    CanonicalType, ConnectorErrorCode, SqlDialect, TableKind, WarningCode,
};
use data2dash_runner::connectors::{
    CollectSink, Connector, ConnectorContext, CutReason, DEFAULT_QUERY_TIMEOUT, DiscoverSink,
    PageCursor, PreviewRequest, QueryParam, QueryRequest, ResultLimits, SecretMap, SortDirection,
    SortSpec, TableRef, check_fields,
    conformance::{
        BadCredentials, ConformanceFixture, assert_query_error_never_leaks_row_value, json_rows,
        run_conformance_suite,
    },
    postgres::{
        PostgresConfig, PostgresConnector, READ_ONLY_ROLE_SQL,
        tls::{char_offset_to_position, is_syntactically_local_host, resolve_host},
        types::{PgWriteError, decode_numeric, write_pg_array_to_json},
    },
};
use futures_util::future::BoxFuture;
use rcgen::{BasicConstraints, CertificateParams, DnType, IsCa, Issuer, KeyPair, SanType};
use serde_json::json;
use tokio_postgres::{Config as PgClientConfig, NoTls, config::SslMode};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

// ============================================================================
// Pure unit tests (no Docker required)
// ============================================================================

#[test]
fn descriptor_meets_conformance_and_declares_all_settings() {
    let pg = PostgresConnector::new();
    let desc = pg.descriptor();
    assert_eq!(desc.kind, "postgres");
    assert_eq!(desc.dialect, Some(SqlDialect::PostgreSql));
    assert!(desc.supports_preview);
    assert!(desc.supports_query);

    let preset_ids: Vec<&str> = desc.presets.iter().map(|p| p.id.as_str()).collect();
    assert!(preset_ids.contains(&"supabase"));
    assert!(preset_ids.contains(&"neon"));

    let find = |key: &str| desc.fields.iter().find(|f| f.key == key).unwrap();
    assert!(find("host").destination);
    assert!(find("port").destination);
    assert!(find("database").destination);
    assert!(find("tls_mode").destination);
    assert!(find("ca_cert").destination);
    assert!(!find("username").destination);
    assert!(find("password").secret);
    assert!(!find("password").destination);

    let valid = json!({
        "host": "db.example.com",
        "port": 5432,
        "database": "analytics",
        "username": "reader",
        "tls_mode": "require",
    });
    check_fields(&desc, &valid).unwrap();
    pg.validate_config(&valid).unwrap();

    // Unknown fields and secret fields in config are rejected.
    let unknown = json!({
        "host": "db.example.com",
        "port": 5432,
        "database": "analytics",
        "username": "reader",
        "sslmode": "disable",
    });
    assert!(check_fields(&desc, &unknown).is_err());

    let leaked_pw = json!({
        "host": "db.example.com",
        "port": 5432,
        "database": "analytics",
        "username": "reader",
        "password": "secret",
    });
    assert!(check_fields(&desc, &leaked_pw).is_err());
}

#[test]
fn local_host_rule_and_tls_validation() {
    for local in [
        "127.0.0.1",
        "127.0.1.5",
        "::1",
        "[::1]",
        "localhost",
        "LOCALHOST",
        "localhost.",
    ] {
        assert!(
            is_syntactically_local_host(local),
            "{local} should be local"
        );
        let cfg = json!({
            "host": local,
            "port": 5432,
            "database": "postgres",
            "username": "reader",
            "tls_mode": "disable",
        });
        PostgresConfig::parse(&cfg).unwrap_or_else(|e| panic!("{local} should allow disable: {e}"));
    }

    for remote in [
        "0.0.0.0",
        "::",
        "192.0.2.10",
        "10.0.0.5",
        "172.17.0.1",
        "host.docker.internal",
        "evil.localhost",
        "localhost.example.com",
        "db.example.com",
    ] {
        assert!(
            !is_syntactically_local_host(remote),
            "{remote} must not be local"
        );
        let cfg = json!({
            "host": remote,
            "port": 5432,
            "database": "postgres",
            "username": "reader",
            "tls_mode": "disable",
        });
        let err = PostgresConfig::parse(&cfg).expect_err("non-local host cannot disable TLS");
        assert_eq!(err.code, ConnectorErrorCode::InvalidConfig);
    }

    // Invalid ports, unix sockets, bad PEM, and static warnings.
    for bad in [
        json!({ "host": "/var/run/postgresql", "port": 5432, "database": "pg", "username": "u" }),
        json!({ "host": "a.example.com,b.example.com", "port": 5432, "database": "pg", "username": "u" }),
        json!({ "host": "db.example.com", "port": 0, "database": "pg", "username": "u" }),
        json!({ "host": "db.example.com", "port": 70000, "database": "pg", "username": "u" }),
        json!({ "host": "db.example.com", "port": "5432", "database": "pg", "username": "u" }),
        json!({ "host": "db.example.com", "port": 5432, "database": "pg", "username": "u", "tls_mode": "prefer" }),
        json!({ "host": "db.example.com", "port": 5432, "database": "pg", "username": "u", "ca_cert": "not-a-pem" }),
    ] {
        assert!(
            PostgresConfig::parse(&bad).is_err(),
            "expected invalid: {bad}"
        );
    }

    let pg = PostgresConnector::new();
    let local_no_tls = json!({
        "host": "127.0.0.1",
        "port": 5432,
        "database": "postgres",
        "username": "reader",
        "tls_mode": "disable",
    });
    let warnings = pg.static_warnings(&local_no_tls);
    assert_eq!(warnings.len(), 1);
    assert_eq!(warnings[0].code, WarningCode::TlsDisabled);

    let with_tls = json!({
        "host": "127.0.0.1",
        "port": 5432,
        "database": "postgres",
        "username": "reader",
        "tls_mode": "require",
    });
    assert!(pg.static_warnings(&with_tls).is_empty());
}

#[tokio::test]
async fn resolve_host_refuses_non_loopback_when_loopback_required() {
    let err = resolve_host("192.0.2.1", 5432, true)
        .await
        .expect_err("non-loopback IP must be rejected when TLS disabled");
    assert_eq!(err.code, ConnectorErrorCode::TlsError);

    let ips = resolve_host("localhost", 5432, true)
        .await
        .expect("localhost resolves");
    assert!(!ips.is_empty());
    assert!(ips.iter().all(|ip| ip.is_loopback()));
}

#[test]
fn numeric_binary_decoding_preserves_full_precision_and_special_values() {
    let encode_raw = |ndigits: u16, weight: i16, sign: u16, dscale: u16, digits: &[u16]| {
        let mut out = Vec::new();
        out.extend_from_slice(&ndigits.to_be_bytes());
        out.extend_from_slice(&weight.to_be_bytes());
        out.extend_from_slice(&sign.to_be_bytes());
        out.extend_from_slice(&dscale.to_be_bytes());
        for d in digits {
            out.extend_from_slice(&d.to_be_bytes());
        }
        out
    };

    assert_eq!(
        decode_numeric(&encode_raw(0, 0, 0x0000, 0, &[])).unwrap(),
        "0"
    );
    assert_eq!(
        decode_numeric(&encode_raw(0, 0, 0x0000, 2, &[])).unwrap(),
        "0.00"
    );
    assert_eq!(
        decode_numeric(&encode_raw(3, 1, 0x0000, 2, &[1, 2345, 6700])).unwrap(),
        "12345.67"
    );
    assert_eq!(
        decode_numeric(&encode_raw(1, -2, 0x4000, 8, &[12])).unwrap(),
        "-0.00000012"
    );
    assert_eq!(
        decode_numeric(&encode_raw(0, 0, 0xC000, 0, &[])).unwrap(),
        "NaN"
    );
    assert_eq!(
        decode_numeric(&encode_raw(0, 0, 0xD000, 0, &[])).unwrap(),
        "Infinity"
    );
    assert_eq!(
        decode_numeric(&encode_raw(0, 0, 0xF000, 0, &[])).unwrap(),
        "-Infinity"
    );
}

#[test]
fn crafted_array_header_with_two_billion_elements_fails_without_allocating() {
    let mut raw = Vec::new();
    raw.extend_from_slice(&1i32.to_be_bytes()); // ndim = 1
    raw.extend_from_slice(&0i32.to_be_bytes()); // has_null = 0
    raw.extend_from_slice(&23i32.to_be_bytes()); // elem_oid = INT4
    raw.extend_from_slice(&i32::MAX.to_be_bytes()); // dim_len = 2^31 - 1
    raw.extend_from_slice(&1i32.to_be_bytes()); // lower_bound = 1
    let mut out = Vec::new();
    let mut writer =
        data2dash_runner::connectors::JsonRowWriter::begin(&mut out, 1024 * 1024).unwrap();
    let err =
        write_pg_array_to_json(&tokio_postgres::types::Type::INT4, &raw, &mut writer).unwrap_err();
    assert_eq!(err, PgWriteError::Decode);
}

#[test]
fn char_offset_to_position_maps_multiline_queries() {
    let sql = "SELECT 1\nFROM nonexistent_table\nWHERE id = 1";
    assert_eq!(char_offset_to_position(sql, 1).unwrap().line, 1);
    assert_eq!(char_offset_to_position(sql, 1).unwrap().column, 1);
    // Offset 15 points to 'n' in nonexistent_table on line 2, col 6.
    let pos = char_offset_to_position(sql, 15).unwrap();
    assert_eq!(pos.line, 2);
    assert_eq!(pos.column, 6);
}

#[tokio::test]
async fn silent_tcp_server_respects_query_timeout_and_test_connection_cancel() {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let port = listener.local_addr().unwrap().port();
    let _accept_task = tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((stream, _)) = listener.accept().await {
            held.push(stream);
        }
    });

    let connector = PostgresConnector::new();
    let cfg = json!({
        "host": "127.0.0.1",
        "port": port,
        "database": "analytics",
        "username": "reader",
        "tls_mode": "disable",
    });
    let secrets = SecretMap::from_pairs([("password", "silent-secret")]);

    // I1 & I2: A 300ms query against a silent TCP server must finish promptly with NetworkUnreachable.
    let ctx_query = ConnectorContext {
        project_id: Uuid::now_v7(),
        source_id: None,
        config: &cfg,
        secrets: &secrets,
        project_dir: None,
        cancel: CancellationToken::new(),
    };
    let req = QueryRequest::raw(
        "SELECT 1".to_owned(),
        Vec::new(),
        Duration::from_millis(300),
    );
    let mut sink = CollectSink::new(ResultLimits::default());
    let err = tokio::time::timeout(
        Duration::from_secs(2),
        connector.query(&ctx_query, &req, &mut sink),
    )
    .await
    .expect("query against silent TCP server must not hang past timeout")
    .unwrap_err();
    assert_eq!(err.code, ConnectorErrorCode::NetworkUnreachable);

    // I1: test_connection against a silent TCP server must respond promptly to cancel.
    let cancel = CancellationToken::new();
    let cancel_trigger = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        cancel_trigger.cancel();
    });
    let ctx_test = ConnectorContext {
        project_id: Uuid::now_v7(),
        source_id: None,
        config: &cfg,
        secrets: &secrets,
        project_dir: None,
        cancel,
    };
    let err = tokio::time::timeout(Duration::from_secs(2), connector.test_connection(&ctx_test))
        .await
        .expect("cancelled test_connection against silent TCP server must return promptly")
        .unwrap_err();
    assert_eq!(err.code, ConnectorErrorCode::Cancelled);
}

// ============================================================================
// Dockerized PostgreSQL 14 & 19 integration tests
// ============================================================================

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("{prefix}-{}", Uuid::now_v7()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct GeneratedTls {
    ca_pem: String,
    wrong_ca_pem: String,
    _cert_dir: TempDir,
}

fn generate_runtime_certs(server_sans: &[&str]) -> GeneratedTls {
    let cert_dir = TempDir::new("d2d-19-tls");

    let mut ca_params = CertificateParams::default();
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    ca_params
        .distinguished_name
        .push(DnType::CommonName, "Data2Dash Test Root CA");
    let ca_key = KeyPair::generate().unwrap();
    let ca_cert = ca_params.self_signed(&ca_key).unwrap();
    let ca_issuer = Issuer::new(ca_params, ca_key);

    let mut wrong_ca_params = CertificateParams::default();
    wrong_ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    wrong_ca_params
        .distinguished_name
        .push(DnType::CommonName, "Data2Dash Untrusted CA");
    let wrong_ca_key = KeyPair::generate().unwrap();
    let wrong_ca_cert = wrong_ca_params.self_signed(&wrong_ca_key).unwrap();

    let mut srv_params = CertificateParams::new(Vec::<String>::new()).unwrap();
    srv_params
        .distinguished_name
        .push(DnType::CommonName, server_sans[0]);
    for san in server_sans {
        if let Ok(ip) = san.parse::<std::net::IpAddr>() {
            srv_params.subject_alt_names.push(SanType::IpAddress(ip));
        } else {
            srv_params
                .subject_alt_names
                .push(SanType::DnsName((*san).try_into().unwrap()));
        }
    }
    let srv_key = KeyPair::generate().unwrap();
    let srv_cert = srv_params.signed_by(&srv_key, &ca_issuer).unwrap();

    std::fs::write(cert_dir.0.join("server.crt"), srv_cert.pem()).unwrap();
    std::fs::write(cert_dir.0.join("server.key"), srv_key.serialize_pem()).unwrap();

    GeneratedTls {
        ca_pem: ca_cert.pem(),
        wrong_ca_pem: wrong_ca_cert.pem(),
        _cert_dir: cert_dir,
    }
}

fn pick_port() -> u16 {
    static NEXT_PORT: AtomicU16 = AtomicU16::new(19710);
    for _ in 0..40 {
        let candidate = NEXT_PORT.fetch_add(1, Ordering::Relaxed);
        let port = 19710 + (candidate - 19710) % 40;
        if TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.local_addr().unwrap().port()
}

struct PgContainer {
    name: String,
    port: u16,
    admin_password: String,
    tls: Option<GeneratedTls>,
}

impl PgContainer {
    async fn start(image: &str, tls_sans: Option<&[&str]>) -> Self {
        let port = pick_port();
        let name = format!("d2d-19-pg-{}", Uuid::now_v7().simple());
        let admin_password = "admin-test-password-19".to_owned();
        let tls = tls_sans.map(generate_runtime_certs);

        let mut cmd = Command::new("docker");
        cmd.args([
            "run",
            "-d",
            "--memory",
            "1g",
            "--name",
            &name,
            "-p",
            &format!("127.0.0.1:{port}:5432"),
            "-e",
            &format!("POSTGRES_PASSWORD={admin_password}"),
            "-e",
            "POSTGRES_DB=analytics",
        ]);

        if let Some(ref certs) = tls {
            let src = certs._cert_dir.0.to_str().unwrap();
            cmd.args([
                "-v",
                &format!("{src}:/tmp/tls-src:ro"),
                "--entrypoint",
                "sh",
                image,
                "-c",
                "mkdir -p /tmp/pg-tls && cp /tmp/tls-src/* /tmp/pg-tls/ && \
                 chown postgres:postgres /tmp/pg-tls/* && chmod 600 /tmp/pg-tls/server.key && \
                 exec docker-entrypoint.sh postgres -c ssl=on \
                 -c ssl_cert_file=/tmp/pg-tls/server.crt \
                 -c ssl_key_file=/tmp/pg-tls/server.key",
            ]);
        } else {
            cmd.arg(image);
        }

        let out = cmd.output().expect("docker run postgres");
        assert!(
            out.status.success(),
            "docker run {image} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );

        let container = Self {
            name,
            port,
            admin_password,
            tls,
        };
        container.wait_ready().await;
        container
    }

    async fn wait_ready(&self) {
        let deadline = Instant::now() + Duration::from_secs(45);
        while Instant::now() < deadline {
            let mut cfg = PgClientConfig::new();
            cfg.host("127.0.0.1")
                .port(self.port)
                .user("postgres")
                .password(&self.admin_password)
                .dbname("analytics")
                .ssl_mode(SslMode::Disable);
            if let Ok((client, conn)) = cfg.connect(NoTls).await {
                tokio::spawn(async move {
                    let _ = conn.await;
                });
                if client.simple_query("SELECT 1").await.is_ok() {
                    return;
                }
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        let logs = Command::new("docker")
            .args(["logs", &self.name])
            .output()
            .map(|o| String::from_utf8_lossy(&o.stderr).into_owned())
            .unwrap_or_default();
        panic!(
            "postgres container {} did not become ready:\n{logs}",
            self.name
        );
    }

    async fn admin_client(&self) -> tokio_postgres::Client {
        let mut cfg = PgClientConfig::new();
        cfg.host("127.0.0.1")
            .port(self.port)
            .user("postgres")
            .password(&self.admin_password)
            .dbname("analytics")
            .ssl_mode(SslMode::Disable);
        let (client, conn) = cfg.connect(NoTls).await.expect("connect admin");
        tokio::spawn(async move {
            let _ = conn.await;
        });
        client
    }
}

impl Drop for PgContainer {
    fn drop(&mut self) {
        let _ = Command::new("docker")
            .args(["rm", "-f", "-v", &self.name])
            .output();
    }
}

#[derive(Default)]
struct CaptureSink {
    tables: Vec<data2dash_protocol::sources::DiscoveredTable>,
}

impl DiscoverSink for CaptureSink {
    fn push_table<'a>(
        &'a mut self,
        table: data2dash_protocol::sources::DiscoveredTable,
    ) -> BoxFuture<'a, Result<(), data2dash_runner::connectors::ConnectorError>> {
        Box::pin(async move {
            self.tables.push(table);
            Ok(())
        })
    }
}

async fn seed_standard_schema(admin: &tokio_postgres::Client) {
    let ro_sql = READ_ONLY_ROLE_SQL
        .replace("'change-me'", "'reader-secret-pw'")
        .replace("your_database", "analytics");

    admin
        .batch_execute(&format!(
            "
            CREATE TABLE customers (
                id BIGINT PRIMARY KEY,
                name TEXT NOT NULL,
                email TEXT NOT NULL
            );
            COMMENT ON TABLE customers IS 'Registered customers';
            COMMENT ON COLUMN customers.email IS 'Primary contact email';

            CREATE TABLE orders (
                id BIGINT PRIMARY KEY,
                customer_id BIGINT NOT NULL REFERENCES customers(id),
                label TEXT NOT NULL,
                amount NUMERIC(18, 4) NOT NULL
            );
            COMMENT ON TABLE orders IS 'Customer orders';

            CREATE VIEW order_summary AS
            SELECT id, customer_id, label, amount FROM orders;

            CREATE TABLE big_items (
                id BIGINT PRIMARY KEY,
                label TEXT NOT NULL
            );

            CREATE TABLE part_parent (
                id INT PRIMARY KEY
            ) PARTITION BY RANGE (id);
            CREATE TABLE part_p1 PARTITION OF part_parent FOR VALUES FROM (1) TO (10);
            CREATE TABLE part_p2 PARTITION OF part_parent FOR VALUES FROM (10) TO (20);
            INSERT INTO part_parent VALUES (1), (11);

            CREATE TABLE part_child (
                id INT PRIMARY KEY,
                pid INT NOT NULL REFERENCES part_parent(id)
            );
            INSERT INTO part_child VALUES (1, 1);

            CREATE TABLE pk_include_tbl (
                id INT NOT NULL,
                extra TEXT NOT NULL,
                PRIMARY KEY (id) INCLUDE (extra)
            );

            CREATE TABLE col_priv_tbl (
                id INT PRIMARY KEY,
                public_note TEXT NOT NULL,
                secret_note TEXT NOT NULL
            );
            INSERT INTO col_priv_tbl VALUES (1, 'visible', 'hidden');

            CREATE TABLE col_unselectable_tbl (id INT PRIMARY KEY, title TEXT);
            CREATE TABLE region_tbl (
                country INT,
                code INT,
                title TEXT NOT NULL,
                PRIMARY KEY (country, code)
            );
            CREATE TABLE fk_hidden_from (
                id INT PRIMARY KEY,
                country INT,
                code INT,
                note TEXT,
                CONSTRAINT fk_hidden_from_region
                    FOREIGN KEY (country, code) REFERENCES region_tbl (country, code),
                CONSTRAINT fk_hidden_from_customer
                    FOREIGN KEY (id) REFERENCES customers (id)
            );
            CREATE TABLE fk_hidden_to (
                id INT PRIMARY KEY,
                secret_id INT REFERENCES col_unselectable_tbl (id)
            );

            INSERT INTO customers VALUES (1, 'Alice', 'alice@example.com'), (2, 'Binh', 'binh@example.com');
            INSERT INTO orders VALUES
                (1, 1, 'ok', 100.50),
                (2, 1, 'ok', 200.75),
                (3, 2, 'ok', 300.00),
                (4, 2, 'other', 400.25);
            INSERT INTO big_items SELECT g, 'item-' || g FROM generate_series(1, 10050) AS g;
            ANALYZE;

            CREATE TABLE part_never_analyzed (id INT) PARTITION BY RANGE (id);
            CREATE TABLE part_never_analyzed_1 PARTITION OF part_never_analyzed
                FOR VALUES FROM (1) TO (10);
            CREATE TABLE part_nested (id INT) PARTITION BY RANGE (id);
            CREATE TABLE part_nested_1 PARTITION OF part_nested
                FOR VALUES FROM (1) TO (10) PARTITION BY RANGE (id);
            CREATE TABLE part_nested_1_1 PARTITION OF part_nested_1 FOR VALUES FROM (1) TO (10);
            INSERT INTO part_nested VALUES (1), (2), (3);
            ANALYZE part_nested_1_1;

            {ro_sql}
            REVOKE SELECT ON col_priv_tbl FROM data2dash_reader;
            GRANT SELECT (id, public_note) ON col_priv_tbl TO data2dash_reader;
            REVOKE SELECT ON fk_hidden_from, col_unselectable_tbl FROM data2dash_reader;
            GRANT SELECT (note) ON fk_hidden_from TO data2dash_reader;
            GRANT SELECT (title) ON col_unselectable_tbl TO data2dash_reader;
            "
        ))
        .await
        .expect("seed standard schema");
}

async fn run_full_suite_for_image(image: &str, expected_major_prefix: &str) {
    let pg = PgContainer::start(image, Some(&["localhost", "127.0.0.1"])).await;
    let admin = pg.admin_client().await;
    seed_standard_schema(&admin).await;

    let ca_pem = pg.tls.as_ref().unwrap().ca_pem.clone();
    let config = json!({
        "host": "localhost",
        "port": pg.port,
        "database": "analytics",
        "username": "data2dash_reader",
        "tls_mode": "require",
        "ca_cert": ca_pem,
    });
    let secrets = SecretMap::from_pairs([("password", "reader-secret-pw")]);

    let connector = PostgresConnector::new();
    let fixture = ConformanceFixture {
        project_id: Uuid::now_v7(),
        project_dir: None,
        valid_config: config.clone(),
        valid_secrets: secrets.clone(),
        bad_credentials: Some(BadCredentials {
            secrets: SecretMap::from_pairs([("password", "bad-secret-needle-xyz")]),
            needle: "bad-secret-needle-xyz".to_owned(),
        }),
        expected_schema: "public".to_owned(),
        expected_table: TableRef {
            database_name: "analytics".to_owned(),
            schema_name: "public".to_owned(),
            name: "orders".to_owned(),
        },
        expected_columns: vec![
            "id".to_owned(),
            "customer_id".to_owned(),
            "label".to_owned(),
            "amount".to_owned(),
        ],
        large_table: Some(TableRef {
            database_name: "analytics".to_owned(),
            schema_name: "public".to_owned(),
            name: "big_items".to_owned(),
        }),
        readonly_select_sql: "SELECT id, label FROM orders ORDER BY id".to_owned(),
        parameterized_sql: "SELECT id FROM orders WHERE label = $1 ORDER BY id".to_owned(),
        parameterized_params: vec![QueryParam::Text("ok".to_owned())],
        expected_parameterized_min_rows: 3,
        write_attempt_sql: "DELETE FROM orders".to_owned(),
        slow_query_sql: "WITH RECURSIVE r(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM r WHERE n < 50000000) SELECT count(*) FROM r".to_owned(),
    };

    run_conformance_suite(&connector, &fixture).await;

    // Verify server version, zero warnings for READ_ONLY_ROLE_SQL + TLS, and discovery metadata.
    let ctx = ConnectorContext {
        project_id: Uuid::now_v7(),
        source_id: Some(Uuid::now_v7()),
        config: &config,
        secrets: &secrets,
        project_dir: None,
        cancel: CancellationToken::new(),
    };

    let test_ans = connector.test_connection(&ctx).await.unwrap();
    assert!(test_ans.ok);
    assert!(
        test_ans
            .server_version
            .as_deref()
            .unwrap()
            .starts_with(expected_major_prefix),
        "unexpected version: {:?}",
        test_ans.server_version
    );
    assert!(
        test_ans.warnings.is_empty(),
        "READ_ONLY_ROLE_SQL + TLS should yield zero warnings, got {:?}",
        test_ans.warnings
    );

    let mut sink = CaptureSink::default();
    let summary = connector.discover(&ctx, &mut sink).await.unwrap();
    assert!(summary.table_count >= 4);
    let orders = sink.tables.iter().find(|t| t.name == "orders").unwrap();
    assert_eq!(orders.kind, TableKind::Table);
    assert_eq!(orders.comment.as_deref(), Some("Customer orders"));
    assert!(orders.row_estimate.unwrap_or(0) >= 4);
    assert_eq!(orders.foreign_keys.len(), 1);
    assert_eq!(orders.foreign_keys[0].to_table, "customers");
    assert_eq!(orders.foreign_keys[0].from_columns, vec!["customer_id"]);
    assert_eq!(orders.foreign_keys[0].to_columns, vec!["id"]);

    let id_col = orders.columns.iter().find(|c| c.name == "id").unwrap();
    assert!(id_col.is_primary_key);
    assert_eq!(id_col.primary_key_position, Some(1));
    assert!(id_col.is_indexed);

    let view = sink
        .tables
        .iter()
        .find(|t| t.name == "order_summary")
        .unwrap();
    assert_eq!(view.kind, TableKind::View);

    let customers = sink.tables.iter().find(|t| t.name == "customers").unwrap();
    let email_col = customers
        .columns
        .iter()
        .find(|c| c.name == "email")
        .unwrap();
    assert_eq!(email_col.comment.as_deref(), Some("Primary contact email"));

    // I4 & Minor 8: Partitioned table gets summed child row_estimate, and FK to partitioned parent
    // is discovered once pointing to parent (not duplicated per partition).
    let part_parent = sink
        .tables
        .iter()
        .find(|t| t.name == "part_parent")
        .unwrap();
    assert_eq!(part_parent.row_estimate, Some(2));
    let part_child = sink.tables.iter().find(|t| t.name == "part_child").unwrap();
    assert_eq!(part_child.foreign_keys.len(), 1);
    assert_eq!(part_child.foreign_keys[0].to_table, "part_parent");

    let find_table = |name: &str| sink.tables.iter().find(|t| t.name == name).unwrap();
    assert_eq!(find_table("part_never_analyzed").row_estimate, None);
    assert_eq!(find_table("part_nested").row_estimate, Some(3));

    // Foreign keys with a hidden column on either side are left out.
    let fk_hidden_from = find_table("fk_hidden_from");
    assert_eq!(fk_hidden_from.columns.len(), 1);
    assert!(fk_hidden_from.foreign_keys.is_empty());
    let fk_hidden_to = find_table("fk_hidden_to");
    assert_eq!(fk_hidden_to.columns.len(), 2);
    assert!(fk_hidden_to.foreign_keys.is_empty());

    // I5: INCLUDE columns on primary key are not reported as PK columns.
    let pk_inc = sink
        .tables
        .iter()
        .find(|t| t.name == "pk_include_tbl")
        .unwrap();
    let pk_id = pk_inc.columns.iter().find(|c| c.name == "id").unwrap();
    let pk_extra = pk_inc.columns.iter().find(|c| c.name == "extra").unwrap();
    assert!(pk_id.is_primary_key);
    assert_eq!(pk_id.primary_key_position, Some(1));
    assert!(!pk_extra.is_primary_key);
    assert_eq!(pk_extra.primary_key_position, None);

    // Minor 2: Column-level SELECT discovers and previews only permitted columns.
    let col_priv = sink
        .tables
        .iter()
        .find(|t| t.name == "col_priv_tbl")
        .unwrap();
    let col_names: Vec<&str> = col_priv.columns.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(col_names, vec!["id", "public_note"]);
    let preview = connector
        .preview_page(
            &ctx,
            &PreviewRequest {
                table: TableRef {
                    database_name: "analytics".to_owned(),
                    schema_name: "public".to_owned(),
                    name: "col_priv_tbl".to_owned(),
                },
                page_size: 10,
                cursor: None,
                sort: Vec::new(),
            },
        )
        .await
        .unwrap();
    assert_eq!(preview.columns.len(), 2);
    assert_eq!(preview.rows.len(), 1);
    assert_eq!(json_rows(&preview.rows)[0][1], json!("visible"));
}

#[tokio::test]
#[ignore = "requires Docker daemon"]
async fn conformance_suite_passes_on_postgres_14() {
    run_full_suite_for_image("postgres:14-alpine", "14.").await;
}

#[tokio::test]
#[ignore = "requires Docker daemon"]
async fn conformance_suite_passes_on_postgres_19() {
    run_full_suite_for_image("postgres:19-alpine", "19.").await;
}

async fn verify_types_on_image(image: &str) {
    let pg = PgContainer::start(image, None).await;
    let admin = pg.admin_client().await;

    admin
        .batch_execute("ALTER DATABASE analytics SET TimeZone TO 'Asia/Ho_Chi_Minh'")
        .await
        .expect("set non-UTC database timezone");
    admin
        .batch_execute(
            "
            CREATE TYPE mood_enum AS ENUM ('happy', 'neutral', 'curious');
            CREATE DOMAIN pos_num_domain AS numeric(20, 4) CHECK (VALUE > 0);
            CREATE TYPE pair_composite AS (a int, b text);
            CREATE TABLE all_types (
                id INT PRIMARY KEY,
                num_precise NUMERIC(60, 20),
                num_12_2 NUMERIC(12, 2),
                num_nan NUMERIC,
                num_pinf NUMERIC,
                num_ninf NUMERIC,
                flt4 REAL,
                flt8_inf DOUBLE PRECISION,
                big_pos BIGINT,
                big_neg BIGINT,
                ts_tz TIMESTAMPTZ,
                ts_inf TIMESTAMPTZ,
                js JSON,
                jsb JSONB,
                js_huge JSON,
                jsb_precise JSONB,
                jsb_inf JSONB,
                jsb_null JSONB,
                arr_jsb JSONB[],
                d_far DATE,
                d_bc DATE,
                tstz_far TIMESTAMPTZ,
                tstz_bc TIMESTAMPTZ,
                t_24 TIME,
                ttz_24 TIMETZ,
                iv INTERVAL,
                arr_big BIGINT[],
                arr_num NUMERIC[],
                arr_2d INT[][],
                arr_empty INT[],
                uid UUID,
                raw_bytes BYTEA,
                mood mood_enum,
                dom_val pos_num_domain,
                null_col TEXT,
                rng INT4RANGE,
                comp pair_composite
            );
            INSERT INTO all_types VALUES (
                1,
                1234567890123456789012345678901234567890.12345678901234567890,
                1.50,
                'NaN',
                'Infinity',
                '-Infinity',
                0.1,
                'Infinity',
                9223372036854775807,
                -9223372036854775808,
                '2026-12-29T03:44:46.123456+00:00',
                'infinity',
                '{\"k\":\"v\",\"n\":1}',
                '{\"tags\":[\"a\",\"b\"]}',
                '{\"n\":123456789012345678901234567890}',
                '{\"n\":123456789012345678.123456789}',
                '{\"n\":1e400}',
                'null',
                ARRAY['{\"n\":1e400}'::jsonb, '{\"n\":123456789012345678.123456789}'::jsonb],
                '10000-01-01',
                '0044-03-15 BC',
                '10000-01-01 00:00:00+00',
                '0044-03-15 00:00:00+00 BC',
                '24:00:00',
                '24:00:00+00',
                '1 year 2 mons 3 days 04:05:06',
                ARRAY[9007199254740993, NULL, -9223372036854775808],
                ARRAY[123456789012345678901234567890.987654321, 'NaN'::numeric, NULL],
                ARRAY[[1, 2], [3, 4]],
                '{}'::int[],
                '01900000-0000-7000-8000-000000000042',
                E'\\\\xDEADBEEF',
                'curious',
                42.1250,
                NULL,
                '[1,10)',
                ROW(7, 'hello')::pair_composite
            );
            ",
        )
        .await
        .expect("seed all_types");

    let config = json!({
        "host": "127.0.0.1",
        "port": pg.port,
        "database": "analytics",
        "username": "postgres",
        "tls_mode": "disable",
    });
    let secrets = SecretMap::from_pairs([("password", pg.admin_password.as_str())]);
    let ctx = ConnectorContext {
        project_id: Uuid::now_v7(),
        source_id: Some(Uuid::now_v7()),
        config: &config,
        secrets: &secrets,
        project_dir: None,
        cancel: CancellationToken::new(),
    };
    let connector = PostgresConnector::new();

    // Check discovery canonical types on enum, domain, array, numeric, timestamptz, unknown.
    let mut sink = CaptureSink::default();
    connector.discover(&ctx, &mut sink).await.unwrap();
    let table = sink.tables.iter().find(|t| t.name == "all_types").unwrap();
    let col_type = |name: &str| {
        table
            .columns
            .iter()
            .find(|c| c.name == name)
            .unwrap()
            .canonical_type
    };
    assert_eq!(col_type("num_precise"), CanonicalType::Decimal);
    assert_eq!(col_type("big_pos"), CanonicalType::Int64);
    assert_eq!(col_type("ts_tz"), CanonicalType::TimestampTz);
    assert_eq!(col_type("js"), CanonicalType::Json);
    assert_eq!(col_type("arr_big"), CanonicalType::Array);
    assert_eq!(col_type("uid"), CanonicalType::Uuid);
    assert_eq!(col_type("raw_bytes"), CanonicalType::Binary);
    assert_eq!(col_type("mood"), CanonicalType::Text);
    assert_eq!(col_type("dom_val"), CanonicalType::Decimal);
    assert_eq!(col_type("rng"), CanonicalType::Unknown);
    assert_eq!(col_type("comp"), CanonicalType::Unknown);

    // Check query() values & wire JSON fidelity.
    let req = QueryRequest::raw("SELECT num_precise, num_12_2, num_nan, num_pinf, num_ninf, flt4, flt8_inf, big_pos, big_neg, ts_tz, ts_inf, js, jsb, js_huge, jsb_precise, jsb_inf, jsb_null, arr_jsb, d_far, d_bc, tstz_far, tstz_bc, t_24, ttz_24, iv, arr_big, arr_num, arr_2d, arr_empty, uid, raw_bytes, mood, dom_val, null_col, rng, comp, ts_tz::timestamp FROM all_types".to_owned(), Vec::new(), DEFAULT_QUERY_TIMEOUT);
    let mut q_sink = CollectSink::new(ResultLimits::default());
    connector.query(&ctx, &req, &mut q_sink).await.unwrap();
    assert_eq!(q_sink.row_count(), 1);
    assert_eq!(q_sink.columns[1].precision, Some(12));
    assert_eq!(q_sink.columns[1].scale, Some(2));

    let row = q_sink.row_json_values(0);
    assert_eq!(
        row[0],
        json!("1234567890123456789012345678901234567890.12345678901234567890")
    );
    assert_eq!(row[1], json!("1.50"));
    assert_eq!(row[2], json!("NaN"));
    assert_eq!(row[3], json!("Infinity"));
    assert_eq!(row[4], json!("-Infinity"));
    assert_eq!(row[5], json!(0.1));
    assert_eq!(row[6], json!("Infinity"));
    assert_eq!(row[7], json!("9223372036854775807"));
    assert_eq!(row[8], json!("-9223372036854775808"));
    assert_eq!(row[9], json!("2026-12-29T03:44:46.123456Z"));
    assert_eq!(row[10], json!("infinity"));
    assert_eq!(row[11], json!(r#"{"k":"v","n":1}"#));
    assert_eq!(row[12], json!(r#"{"tags": ["a", "b"]}"#));
    assert_eq!(row[13], json!(r#"{"n":123456789012345678901234567890}"#));
    assert_eq!(row[14], json!(r#"{"n": 123456789012345678.123456789}"#));
    let jsonb_1e400 = format!(r#"{{"n": 1{}}}"#, "0".repeat(400));
    assert_eq!(row[15], json!(jsonb_1e400));
    assert_eq!(row[16], json!("null"));
    assert_eq!(
        row[17],
        json!([jsonb_1e400, r#"{"n": 123456789012345678.123456789}"#])
    );
    assert_eq!(row[18], json!("10000-01-01"));
    assert_eq!(row[19], json!("0044-03-15 BC"));
    assert_eq!(row[20], json!("10000-01-01T00:00:00Z"));
    assert_eq!(row[21], json!("0044-03-15T00:00:00Z BC"));
    assert_eq!(row[22], json!("24:00:00"));
    assert_eq!(row[23], json!("24:00:00+00:00"));
    assert_eq!(row[24], json!("1 year 2 mons 3 days 04:05:06"));
    assert_eq!(
        row[25],
        json!(["9007199254740993", null, "-9223372036854775808"])
    );
    assert_eq!(
        row[26],
        json!(["123456789012345678901234567890.987654321", "NaN", null])
    );
    assert_eq!(row[27], json!([["1", "2"], ["3", "4"]]));
    assert_eq!(row[28], json!([]));
    assert_eq!(row[29], json!("01900000-0000-7000-8000-000000000042"));
    assert_eq!(row[30], json!("3q2+7w=="));
    assert_eq!(row[31], json!("curious"));
    assert_eq!(row[32], json!("42.1250"));
    assert_eq!(row[33], json!(null));
    assert_eq!(row[34], json!("[1,10)"));
    assert_eq!(row[35], json!("(7,hello)"));
    assert_eq!(row[36], json!("2026-12-29T03:44:46.123456"));

    // Verify preview_page also handles 1e400 JSONB, FLOAT4, and extended dates/times without failure.
    let preview = connector
        .preview_page(
            &ctx,
            &PreviewRequest {
                table: TableRef {
                    database_name: "analytics".to_owned(),
                    schema_name: "public".to_owned(),
                    name: "all_types".to_owned(),
                },
                page_size: 10,
                cursor: None,
                sort: Vec::new(),
            },
        )
        .await
        .unwrap();
    assert_eq!(preview.rows.len(), 1);
    let preview_row = json_rows(&preview.rows).remove(0);
    let flt4_idx = preview
        .columns
        .iter()
        .position(|c| c.name == "flt4")
        .unwrap();
    assert_eq!(preview_row[flt4_idx], json!(0.1));
    let flt8_idx = preview
        .columns
        .iter()
        .position(|c| c.name == "flt8_inf")
        .unwrap();
    assert_eq!(preview_row[flt8_idx], json!("Infinity"));
}

#[tokio::test]
#[ignore = "requires Docker daemon"]
async fn types_arrive_without_loss_on_postgres_14_and_19() {
    verify_types_on_image("postgres:14-alpine").await;
    verify_types_on_image("postgres:19-alpine").await;
}

#[tokio::test]
#[ignore = "requires Docker daemon"]
async fn tls_verification_and_no_silent_fallback() {
    let connector = PostgresConnector::new();

    // 1. Server with cert SAN = other.example.com only (mismatch for localhost & 127.0.0.1).
    let pg_tls = PgContainer::start("postgres:19-alpine", Some(&["other.example.com"])).await;
    let certs = pg_tls.tls.as_ref().unwrap();
    let secrets = SecretMap::from_pairs([("password", pg_tls.admin_password.as_str())]);

    // Wrong hostname fails with TlsError.
    let wrong_host_cfg = json!({
        "host": "localhost",
        "port": pg_tls.port,
        "database": "analytics",
        "username": "postgres",
        "tls_mode": "require",
        "ca_cert": certs.ca_pem,
    });
    let ctx = ConnectorContext {
        project_id: Uuid::now_v7(),
        source_id: None,
        config: &wrong_host_cfg,
        secrets: &secrets,
        project_dir: None,
        cancel: CancellationToken::new(),
    };
    let err = connector.test_connection(&ctx).await.unwrap_err();
    assert_eq!(err.code, ConnectorErrorCode::TlsError);

    // Wrong CA fails with TlsError.
    let pg_valid =
        PgContainer::start("postgres:19-alpine", Some(&["localhost", "127.0.0.1"])).await;
    let valid_certs = pg_valid.tls.as_ref().unwrap();
    let valid_secrets = SecretMap::from_pairs([("password", pg_valid.admin_password.as_str())]);

    let wrong_ca_cfg = json!({
        "host": "localhost",
        "port": pg_valid.port,
        "database": "analytics",
        "username": "postgres",
        "tls_mode": "require",
        "ca_cert": valid_certs.wrong_ca_pem,
    });
    let ctx_wrong_ca = ConnectorContext {
        project_id: Uuid::now_v7(),
        source_id: None,
        config: &wrong_ca_cfg,
        secrets: &valid_secrets,
        project_dir: None,
        cancel: CancellationToken::new(),
    };
    let err = connector.test_connection(&ctx_wrong_ca).await.unwrap_err();
    assert_eq!(err.code, ConnectorErrorCode::TlsError);

    // Valid CA + matching host succeeds.
    let ok_cfg = json!({
        "host": "127.0.0.1",
        "port": pg_valid.port,
        "database": "analytics",
        "username": "postgres",
        "tls_mode": "require",
        "ca_cert": valid_certs.ca_pem,
    });
    let ctx_ok = ConnectorContext {
        project_id: Uuid::now_v7(),
        source_id: None,
        config: &ok_cfg,
        secrets: &valid_secrets,
        project_dir: None,
        cancel: CancellationToken::new(),
    };
    assert!(connector.test_connection(&ctx_ok).await.unwrap().ok);

    // 2. Non-TLS server with tls_mode = require must NOT silently fall back to plaintext.
    let pg_plain = PgContainer::start("postgres:19-alpine", None).await;
    let plain_secrets = SecretMap::from_pairs([("password", pg_plain.admin_password.as_str())]);
    let require_on_plain = json!({
        "host": "127.0.0.1",
        "port": pg_plain.port,
        "database": "analytics",
        "username": "postgres",
        "tls_mode": "require",
    });
    let ctx_plain = ConnectorContext {
        project_id: Uuid::now_v7(),
        source_id: None,
        config: &require_on_plain,
        secrets: &plain_secrets,
        project_dir: None,
        cancel: CancellationToken::new(),
    };
    let err = connector.test_connection(&ctx_plain).await.unwrap_err();
    assert_eq!(err.code, ConnectorErrorCode::TlsError);
}

#[tokio::test]
#[ignore = "requires Docker daemon"]
async fn warnings_detect_superuser_write_rights_roles_default_grants_and_ownership() {
    // Use PG 14 so we also prove default PUBLIC CREATE on schema public is caught!
    let pg = PgContainer::start("postgres:14-alpine", None).await;
    let admin = pg.admin_client().await;
    admin
        .batch_execute(
            "
            CREATE TABLE t1 (id INT PRIMARY KEY);
            CREATE SCHEMA isolated;
            CREATE TABLE isolated.t2 (id INT PRIMARY KEY);

            -- 1. User with direct write grant
            CREATE ROLE direct_writer WITH LOGIN PASSWORD 'pw-test';
            REVOKE CREATE ON SCHEMA public FROM PUBLIC;
            GRANT USAGE ON SCHEMA public TO direct_writer;
            GRANT SELECT, INSERT ON t1 TO direct_writer;

            -- 2. User inheriting write rights via NOINHERIT role
            CREATE ROLE group_writer;
            GRANT USAGE ON SCHEMA public TO group_writer;
            GRANT UPDATE ON t1 TO group_writer;
            CREATE ROLE role_member WITH LOGIN NOINHERIT PASSWORD 'pw-test';
            GRANT group_writer TO role_member;

            -- 3. User with ALTER DEFAULT PRIVILEGES write grant (even before new tables exist)
            CREATE ROLE default_writer WITH LOGIN PASSWORD 'pw-test';
            GRANT USAGE ON SCHEMA isolated TO default_writer;
            GRANT SELECT ON isolated.t2 TO default_writer;
            ALTER DEFAULT PRIVILEGES IN SCHEMA isolated GRANT DELETE ON TABLES TO default_writer;

            -- 4. Table owner without extra grants
            CREATE ROLE table_owner_u WITH LOGIN PASSWORD 'pw-test';
            CREATE TABLE owned_t (id INT PRIMARY KEY);
            ALTER TABLE owned_t OWNER TO table_owner_u;

            -- 5. Read-only user who still inherits PUBLIC schema CREATE if not revoked
            CREATE SCHEMA open_schema;
            GRANT CREATE ON SCHEMA open_schema TO PUBLIC;
            CREATE ROLE public_create_u WITH LOGIN PASSWORD 'pw-test';
            GRANT USAGE ON SCHEMA public TO public_create_u;
            GRANT SELECT ON t1 TO public_create_u;
            ",
        )
        .await
        .unwrap();

    let connector = &PostgresConnector::new();
    let test_user = |username: &str, pw: &str| {
        let cfg = json!({
            "host": "127.0.0.1",
            "port": pg.port,
            "database": "analytics",
            "username": username,
            "tls_mode": "disable",
        });
        let secrets = SecretMap::from_pairs([("password", pw)]);
        async move {
            let ctx = ConnectorContext {
                project_id: Uuid::now_v7(),
                source_id: None,
                config: &cfg,
                secrets: &secrets,
                project_dir: None,
                cancel: CancellationToken::new(),
            };
            connector.test_connection(&ctx).await.unwrap()
        }
    };

    let su = test_user("postgres", &pg.admin_password).await;
    assert!(su.warnings.iter().any(|w| w.code == WarningCode::Superuser));

    let dw = test_user("direct_writer", "pw-test").await;
    assert!(
        dw.warnings
            .iter()
            .any(|w| w.code == WarningCode::WriteRights)
    );

    let rm = test_user("role_member", "pw-test").await;
    assert!(
        rm.warnings
            .iter()
            .any(|w| w.code == WarningCode::WriteRights)
    );

    let def = test_user("default_writer", "pw-test").await;
    assert!(
        def.warnings
            .iter()
            .any(|w| w.code == WarningCode::WriteRights)
    );

    let own = test_user("table_owner_u", "pw-test").await;
    assert!(
        own.warnings
            .iter()
            .any(|w| w.code == WarningCode::TableOwner)
    );

    let pub_create = test_user("public_create_u", "pw-test").await;
    assert!(
        pub_create
            .warnings
            .iter()
            .any(|w| w.code == WarningCode::WriteRights)
    );
}

#[tokio::test]
#[ignore = "requires Docker daemon"]
async fn cancellation_timeout_streaming_and_error_redaction() {
    let pg = PgContainer::start("postgres:19-alpine", None).await;
    let admin = pg.admin_client().await;
    admin
        .batch_execute(
            "CREATE TABLE items (id INT PRIMARY KEY); INSERT INTO items VALUES (1), (2);",
        )
        .await
        .unwrap();

    let connector = PostgresConnector::new();
    let cfg = json!({
        "host": "127.0.0.1",
        "port": pg.port,
        "database": "analytics",
        "username": "postgres",
        "tls_mode": "disable",
    });
    let secrets = SecretMap::from_pairs([("password", pg.admin_password.as_str())]);

    // 1. 100-million-row generation with row limit stops promptly without buffering all rows.
    let ctx_stream = ConnectorContext {
        project_id: Uuid::now_v7(),
        source_id: None,
        config: &cfg,
        secrets: &secrets,
        project_dir: None,
        cancel: CancellationToken::new(),
    };
    // In `FROM`, PostgreSQL would write all the rows out before it returns the first one.
    let req_stream = QueryRequest::raw(
        "SELECT generate_series(1, 100000000) AS g".to_owned(),
        Vec::new(),
        DEFAULT_QUERY_TIMEOUT,
    );
    let mut stream_sink = CollectSink::new(ResultLimits {
        max_rows: 25,
        ..ResultLimits::default()
    });
    connector
        .query(&ctx_stream, &req_stream, &mut stream_sink)
        .await
        .unwrap();
    assert_eq!(stream_sink.row_count(), 25);
    assert_eq!(stream_sink.cut(), Some(CutReason::Rows));
    assert_eq!(stream_sink.rows.len(), 25);

    // 1b. ByteLimit truncation and runtime SQL error position mapping.
    let req_bytes = QueryRequest::raw(
        "SELECT repeat('x', 40) FROM generate_series(1, 10)".to_owned(),
        Vec::new(),
        DEFAULT_QUERY_TIMEOUT,
    );
    let mut byte_sink = CollectSink::new(ResultLimits {
        max_bytes: 90,
        ..ResultLimits::default()
    });
    connector
        .query(&ctx_stream, &req_bytes, &mut byte_sink)
        .await
        .unwrap();
    assert_eq!(byte_sink.cut(), Some(CutReason::Bytes));
    assert!(byte_sink.row_count() >= 1 && byte_sink.row_count() < 10);

    // Minor 1: Even the very first row exceeding max_bytes fails with RowTooLarge.
    let req_first_huge = QueryRequest::raw(
        "SELECT repeat('x', 2000)".to_owned(),
        Vec::new(),
        DEFAULT_QUERY_TIMEOUT,
    );
    let mut first_huge_sink = CollectSink::new(ResultLimits {
        max_bytes: 1000,
        ..ResultLimits::default()
    });
    let first_huge_err = connector
        .query(&ctx_stream, &req_first_huge, &mut first_huge_sink)
        .await
        .unwrap_err();
    assert_eq!(first_huge_err.code, ConnectorErrorCode::RowTooLarge);

    // Minor 4: Undefined column and division by zero map cleanly to SyntaxError with useful detail.
    let req_bad_col = QueryRequest::raw(
        "SELECT nope FROM items".to_owned(),
        Vec::new(),
        DEFAULT_QUERY_TIMEOUT,
    );
    let mut bc_sink = CollectSink::new(ResultLimits::default());
    let col_err = connector
        .query(&ctx_stream, &req_bad_col, &mut bc_sink)
        .await
        .unwrap_err();
    assert_eq!(col_err.code, ConnectorErrorCode::SyntaxError);
    assert!(col_err.message.contains("nope"), "{col_err:?}");

    let req_div_zero =
        QueryRequest::raw("SELECT 1 / 0".to_owned(), Vec::new(), DEFAULT_QUERY_TIMEOUT);
    let mut dz_sink = CollectSink::new(ResultLimits::default());
    let dz_err = connector
        .query(&ctx_stream, &req_div_zero, &mut dz_sink)
        .await
        .unwrap_err();
    assert_eq!(dz_err.code, ConnectorErrorCode::ValueError);
    assert!(dz_err.message.contains("zero"), "{dz_err:?}");

    let req_missing = QueryRequest::raw(
        "SELECT 1\nFROM does_not_exist_tbl".to_owned(),
        Vec::new(),
        DEFAULT_QUERY_TIMEOUT,
    );
    let mut m_sink = CollectSink::new(ResultLimits::default());
    let tbl_err = connector
        .query(&ctx_stream, &req_missing, &mut m_sink)
        .await
        .unwrap_err();
    assert_eq!(tbl_err.code, ConnectorErrorCode::TableNotFound);
    let pos = tbl_err
        .position
        .expect("PostgreSQL provides error position");
    assert_eq!(pos.line, 2);
    assert_eq!(pos.column, 6);

    // 1c. Even with a superuser login, the DB-side READ ONLY transaction blocks writes directly.
    let pg_cfg = PostgresConfig::parse(&cfg).unwrap();
    let mut raw_conn = data2dash_runner::connectors::postgres::tls::connect(
        &pg_cfg,
        pg.admin_password.as_str(),
        &CancellationToken::new(),
        Duration::from_secs(10),
    )
    .await
    .unwrap();
    let ro_tx = data2dash_runner::connectors::postgres::tls::begin_read_only_tx(
        &mut raw_conn.client,
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    let ro_err = ro_tx
        .batch_execute("INSERT INTO items VALUES (999)")
        .await
        .unwrap_err();
    let mapped_ro = data2dash_runner::connectors::postgres::tls::map_driver_error(&ro_err);
    assert_eq!(mapped_ro.code, ConnectorErrorCode::ReadOnlyViolation);
    let _ = ro_tx.rollback().await;

    // 2. Statement timeout enforces query timeout on database.
    let req_timeout = QueryRequest::raw("WITH RECURSIVE r(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM r WHERE n < 200000000) SELECT count(*) FROM r".to_owned(), Vec::new(), Duration::from_secs(1));
    let mut to_sink = CollectSink::new(ResultLimits::default());
    let err = connector
        .query(&ctx_stream, &req_timeout, &mut to_sink)
        .await
        .unwrap_err();
    assert_eq!(err.code, ConnectorErrorCode::QueryTimeout);

    // 3. Cancellation stops query in pg_stat_activity within 2 seconds.
    let cancel = CancellationToken::new();
    let cancel_trigger = cancel.clone();
    let ctx_cancel = ConnectorContext {
        project_id: Uuid::now_v7(),
        source_id: None,
        config: &cfg,
        secrets: &secrets,
        project_dir: None,
        cancel,
    };
    let marker = "d2d_cancel_marker_19";
    let req_cancel = QueryRequest::raw(
        format!(
            "WITH RECURSIVE r(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM r WHERE n < 500000000) SELECT count(*), '{marker}' FROM r"
        ),
        Vec::new(),
        DEFAULT_QUERY_TIMEOUT,
    );
    let mut cancel_sink = CollectSink::new(ResultLimits::default());
    let query_fut = async {
        tokio::time::timeout(
            Duration::from_secs(6),
            connector.query(&ctx_cancel, &req_cancel, &mut cancel_sink),
        )
        .await
    };
    let monitor_fut = async {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut saw_active = false;
        while Instant::now() < deadline {
            let active: i64 = admin
                .query_one(
                    "SELECT count(*) FROM pg_stat_activity WHERE state = 'active' AND query LIKE $1",
                    &[&format!("%{marker}%")],
                )
                .await
                .unwrap()
                .get(0);
            if active > 0 {
                saw_active = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        assert!(
            saw_active,
            "expected slow query to appear in pg_stat_activity"
        );
        let cancel_started = Instant::now();
        cancel_trigger.cancel();
        cancel_started
    };

    let (query_res, cancel_started) = tokio::join!(query_fut, monitor_fut);
    let answer_elapsed = cancel_started.elapsed();
    assert!(
        answer_elapsed < Duration::from_secs(2),
        "cancellation took too long: {answer_elapsed:?}"
    );
    let err = query_res
        .expect("query must return promptly after cancellation")
        .unwrap_err();
    assert_eq!(err.code, ConnectorErrorCode::Cancelled);

    // The answer only says that the cancel request was sent. #26 asks for the database itself.
    let db_elapsed = loop {
        let remaining: i64 = admin
            .query_one(
                "SELECT count(*) FROM pg_stat_activity WHERE state = 'active' AND query LIKE $1",
                &[&format!("%{marker}%")],
            )
            .await
            .unwrap()
            .get(0);
        let elapsed = cancel_started.elapsed();
        assert!(
            elapsed < Duration::from_secs(2),
            "{remaining} cancelled queries active on PostgreSQL after {elapsed:?}"
        );
        if remaining == 0 {
            break elapsed;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    println!("pg_cancel_stop: answer={answer_elapsed:?} db_inactive={db_elapsed:?}");

    // 4. Error mapping never exposes password or host/port.
    let unreachable_port = pick_port();
    let bad_cfg = json!({
        "host": "127.0.0.1",
        "port": unreachable_port,
        "database": "analytics",
        "username": "postgres",
        "tls_mode": "disable",
    });
    let bad_secrets = SecretMap::from_pairs([("password", "ultra-secret-leak-check")]);
    let ctx_unreachable = ConnectorContext {
        project_id: Uuid::now_v7(),
        source_id: None,
        config: &bad_cfg,
        secrets: &bad_secrets,
        project_dir: None,
        cancel: CancellationToken::new(),
    };
    let net_err = PostgresConnector::new()
        .test_connection(&ctx_unreachable)
        .await
        .unwrap_err();
    assert_eq!(net_err.code, ConnectorErrorCode::NetworkUnreachable);
    let rendered = format!("{net_err:?}");
    assert!(!rendered.contains("ultra-secret-leak-check"));
    assert!(!rendered.contains(&unreachable_port.to_string()));
    assert!(!rendered.contains("127.0.0.1"));
}

async fn verify_errors_and_sorting_on_image(image: &str) {
    let pg = PgContainer::start(image, None).await;
    let admin = pg.admin_client().await;
    admin
        .batch_execute(
            "
            CREATE TABLE people (email TEXT NOT NULL);
            INSERT INTO people VALUES ('alice@example.com'), ('SECRET-VALUE-123');
            CREATE VIEW broken_view AS SELECT email::int AS n FROM people;

            CREATE TABLE sortable (id INT PRIMARY KEY, price MONEY, span INTERVAL, r INT4RANGE);
            INSERT INTO sortable VALUES
                (1, 100, '100 days', '[100,101)'),
                (2, 9, '9 days', '[9,10)'),
                (3, 20, '20 days', '[20,21)');
            CREATE TABLE span_key (span INTERVAL PRIMARY KEY);
            INSERT INTO span_key VALUES ('100 days'), ('9 days'), ('20 days');

            CREATE TABLE ties (id INT PRIMARY KEY, grp TEXT NOT NULL);
            INSERT INTO ties SELECT n, 'group-' || n % 2 FROM generate_series(1, 2048) n;
            CREATE TABLE ties_no_key AS SELECT grp, id AS n FROM ties;
            CREATE VIEW ties_view AS SELECT * FROM ties_no_key;
            CREATE TABLE ties_json AS SELECT grp, json_build_object('n', id) AS j FROM ties;
            CREATE TABLE ties_point AS SELECT grp, point(id, 1) AS p FROM ties;
            CREATE TABLE ties_unique_key (grp TEXT, a INT NOT NULL, b INT NOT NULL, UNIQUE (a, b));
            INSERT INTO ties_unique_key SELECT grp, 1, id FROM ties;
            CREATE TABLE ties_nulls (grp TEXT, a INT UNIQUE, b INT);
            INSERT INTO ties_nulls SELECT grp, NULL, id FROM ties;
            CREATE TABLE ties_partial_key (grp TEXT, a INT NOT NULL, b INT);
            CREATE UNIQUE INDEX ON ties_partial_key (a) WHERE b < 0;
            INSERT INTO ties_partial_key SELECT grp, 1, id FROM ties;
            -- The key of a parent does not cover the rows of its children.
            CREATE TABLE ties_parent (id INT PRIMARY KEY, grp TEXT, n INT);
            CREATE TABLE ties_child () INHERITS (ties_parent);
            INSERT INTO ties_child SELECT 1, grp, id FROM ties;

            -- Above a quarter of the default shared_buffers (128 MB), a scan can start anywhere.
            CREATE TABLE large_parent (id INT PRIMARY KEY, body TEXT);
            CREATE TABLE large_child () INHERITS (large_parent);
            INSERT INTO large_parent SELECT n, repeat('x', 1000) FROM generate_series(1, 45000) n;
            INSERT INTO large_child VALUES (0, 'child');
            -- Many rows read for few expected ones: the planner chooses parallel workers.
            CREATE TABLE many_rows AS SELECT n FROM generate_series(1, 500000) n;
            CREATE VIEW parallel_view AS
                SELECT * FROM many_rows WHERE n % 250 = 0 AND n % 2 = 0;
            ANALYZE many_rows;
            ",
        )
        .await
        .unwrap();

    let connector = PostgresConnector::new();
    let cfg = json!({
        "host": "127.0.0.1",
        "port": pg.port,
        "database": "analytics",
        "username": "postgres",
        "tls_mode": "disable",
    });
    let secrets = SecretMap::from_pairs([("password", pg.admin_password.as_str())]);
    let ctx = ConnectorContext {
        project_id: Uuid::now_v7(),
        source_id: None,
        config: &cfg,
        secrets: &secrets,
        project_dir: None,
        cancel: CancellationToken::new(),
    };

    for (sql, code) in [
        (
            "SELECT email::int FROM people",
            ConnectorErrorCode::ValueError,
        ),
        (
            "SELECT email::date FROM people",
            ConnectorErrorCode::ValueError,
        ),
        (
            "SELECT email::json FROM people",
            ConnectorErrorCode::ValueError,
        ),
        // Class 42 at run time quotes the value as well.
        (
            "SELECT split_part(email, '@', 1)::regclass FROM people",
            ConnectorErrorCode::TableNotFound,
        ),
        (
            "SELECT split_part(email, '@', 1)::regtype FROM people",
            ConnectorErrorCode::SyntaxError,
        ),
    ] {
        let req = QueryRequest::raw(sql.to_owned(), Vec::new(), DEFAULT_QUERY_TIMEOUT);
        let mut sink = CollectSink::new(ResultLimits::default());
        let err = connector.query(&ctx, &req, &mut sink).await.unwrap_err();
        assert_eq!(err.code, code, "{sql}: {err:?}");
        assert!(!format!("{err:?}").contains("alice"), "{sql}: {err:?}");
    }

    assert_query_error_never_leaks_row_value(
        &connector,
        &ctx,
        "SELECT email::int FROM people WHERE email = 'SECRET-VALUE-123'",
        ConnectorErrorCode::ValueError,
        "SECRET-VALUE-123",
    )
    .await;

    let preview = async |table: &str, sort: Vec<SortSpec>| {
        connector
            .preview_page(
                &ctx,
                &PreviewRequest {
                    table: TableRef {
                        database_name: "analytics".to_owned(),
                        schema_name: "public".to_owned(),
                        name: table.to_owned(),
                    },
                    page_size: 10,
                    cursor: None,
                    sort,
                },
            )
            .await
    };

    let err = preview("broken_view", Vec::new()).await.unwrap_err();
    assert_eq!(err.code, ConnectorErrorCode::ValueError);
    assert!(!format!("{err:?}").contains("alice"), "{err:?}");

    // Rare type `price` (`MONEY`) triggers `prepare_checked_query` wrapping; position stays
    // aligned to line 2 in the user's SQL if reported.
    let wrapped_req = QueryRequest::raw(
        "SELECT price,\n  ('x' || id)::int AS boom FROM sortable".to_owned(),
        Vec::new(),
        DEFAULT_QUERY_TIMEOUT,
    );
    let mut wrapped_sink = CollectSink::new(ResultLimits::default());
    let wrapped_err = connector
        .query(&ctx, &wrapped_req, &mut wrapped_sink)
        .await
        .unwrap_err();
    if let Some(pos) = wrapped_err.position {
        assert_eq!(pos.line, 2, "{wrapped_err:?}");
    }

    for column in ["price", "span", "r"] {
        for (direction, expected) in [
            (SortDirection::Asc, [2, 3, 1]),
            (SortDirection::Desc, [1, 3, 2]),
        ] {
            let page = preview(
                "sortable",
                vec![SortSpec {
                    column: column.to_owned(),
                    direction,
                }],
            )
            .await
            .unwrap();
            let ids: Vec<_> = json_rows(&page.rows)
                .into_iter()
                .map(|r| r[0].clone())
                .collect();
            assert_eq!(
                ids,
                expected.map(|id: i32| json!(id.to_string())),
                "{column} {direction:?}"
            );
        }
    }

    verify_preview_pages_have_no_repeats(&connector, &ctx).await;

    let page = preview("span_key", Vec::new()).await.unwrap();
    let spans: Vec<_> = json_rows(&page.rows)
        .into_iter()
        .map(|r| r[0].clone())
        .collect();
    assert_eq!(
        spans,
        [json!("9 days"), json!("20 days"), json!("100 days")]
    );
}

/// Reads all pages and returns the number of rows and of distinct rows.
async fn page_through(
    connector: &PostgresConnector,
    ctx: &ConnectorContext<'_>,
    table: &str,
    sort: Vec<SortSpec>,
) -> (usize, usize) {
    let mut request = PreviewRequest {
        table: TableRef {
            database_name: "analytics".to_owned(),
            schema_name: "public".to_owned(),
            name: table.to_owned(),
        },
        page_size: 100,
        cursor: None,
        sort,
    };
    let mut rows = 0;
    let mut distinct = HashSet::new();
    loop {
        let page = connector.preview_page(ctx, &request).await.unwrap();
        rows += page.rows.len();
        distinct.extend(page.rows.iter().map(|row| format!("{row:?}")));
        request.cursor = page.next_cursor;
        if request.cursor.is_none() {
            return (rows, distinct.len());
        }
    }
}

async fn verify_preview_pages_have_no_repeats(
    connector: &PostgresConnector,
    ctx: &ConnectorContext<'_>,
) {
    let mut broken = Vec::new();
    for table in [
        "ties",
        "ties_no_key",
        "ties_view",
        "ties_json",
        "ties_point",
        "ties_unique_key",
        "ties_nulls",
        "ties_partial_key",
        "ties_parent",
    ] {
        for direction in [SortDirection::Asc, SortDirection::Desc] {
            let sort = vec![SortSpec {
                column: "grp".to_owned(),
                direction,
            }];
            let found = page_through(connector, ctx, table, sort).await;
            if found != (2048, 2048) {
                broken.push((table, Some(direction), found));
            }
        }
    }
    // Without a sort, the order is the one of the scan.
    for (table, expected) in [("large_parent", 10_100), ("parallel_view", 2_000)] {
        let found = page_through(connector, ctx, table, Vec::new()).await;
        if found != (expected, expected) {
            broken.push((table, None, found));
        }
    }
    assert!(
        broken.is_empty(),
        "pages repeat or skip rows (table, sort, (rows, distinct)): {broken:#?}"
    );
}

#[tokio::test]
#[ignore = "requires Docker daemon"]
async fn errors_hide_row_values_and_preview_pages_are_stable_on_postgres_14() {
    verify_errors_and_sorting_on_image("postgres:14-alpine").await;
}

#[tokio::test]
#[ignore = "requires Docker daemon"]
async fn errors_hide_row_values_and_preview_pages_are_stable_on_postgres_19() {
    verify_errors_and_sorting_on_image("postgres:19-alpine").await;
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

#[tokio::test]
#[ignore = "requires Docker daemon"]
async fn oversized_and_large_rows_stay_under_100_mib_and_tls_cancel_stops_query() {
    if let Ok(mode) = std::env::var("D2D_PG_MEM_SUBPROCESS") {
        let port: u16 = std::env::var("D2D_PG_MEM_PORT").unwrap().parse().unwrap();
        let ca_pem = std::env::var("D2D_PG_MEM_CA").unwrap();
        let start_hwm = read_vm_hwm_kib();
        let connector = PostgresConnector::new();
        let cfg = json!({
            "host": "127.0.0.1",
            "port": port,
            "database": "analytics",
            "username": "postgres",
            "tls_mode": "require",
            "ca_cert": ca_pem,
        });
        let secrets = SecretMap::from_pairs([("password", "admin-test-password-19")]);
        let ctx = ConnectorContext {
            project_id: Uuid::now_v7(),
            source_id: None,
            config: &cfg,
            secrets: &secrets,
            project_dir: None,
            cancel: CancellationToken::new(),
        };
        let mut sink = CollectSink::new(ResultLimits::default());
        match mode.as_str() {
            "4mb" => {
                let req = QueryRequest::raw(
                    "SELECT repeat('x', 4194304) FROM generate_series(1, 200)".to_owned(),
                    Vec::new(),
                    DEFAULT_QUERY_TIMEOUT,
                );
                connector.query(&ctx, &req, &mut sink).await.unwrap();
                assert_eq!(sink.row_count(), 2);
                assert_eq!(sink.cut(), Some(CutReason::Bytes));
            }
            "300mb" => {
                let req = QueryRequest::raw(
                    "SELECT repeat('x', 300000000)".to_owned(),
                    Vec::new(),
                    DEFAULT_QUERY_TIMEOUT,
                );
                let err = connector.query(&ctx, &req, &mut sink).await.unwrap_err();
                assert_eq!(err.code, ConnectorErrorCode::RowTooLarge);
            }
            "null8m" => {
                let req = QueryRequest::raw(
                    "SELECT array_fill(NULL::int, ARRAY[8000000])".to_owned(),
                    Vec::new(),
                    DEFAULT_QUERY_TIMEOUT,
                );
                let err = connector.query(&ctx, &req, &mut sink).await.unwrap_err();
                assert_eq!(err.code, ConnectorErrorCode::RowTooLarge);
            }
            "chr1" => {
                let req = QueryRequest::raw(
                    "SELECT repeat(chr(1), 30000000)".to_owned(),
                    Vec::new(),
                    DEFAULT_QUERY_TIMEOUT,
                );
                let err = connector.query(&ctx, &req, &mut sink).await.unwrap_err();
                assert_eq!(err.code, ConnectorErrorCode::RowTooLarge);
            }
            "arr_3m_6d" => {
                let req = QueryRequest::raw(
                    "SELECT array_fill(1, ARRAY[3000000,1,1,1,1,1])".to_owned(),
                    Vec::new(),
                    DEFAULT_QUERY_TIMEOUT,
                );
                let err = connector.query(&ctx, &req, &mut sink).await.unwrap_err();
                assert_eq!(err.code, ConnectorErrorCode::RowTooLarge);
            }
            "arr_2m_2d" => {
                let req = QueryRequest::raw(
                    "SELECT array_fill(1, ARRAY[2000000,1])".to_owned(),
                    Vec::new(),
                    DEFAULT_QUERY_TIMEOUT,
                );
                let err = connector.query(&ctx, &req, &mut sink).await.unwrap_err();
                assert_eq!(err.code, ConnectorErrorCode::RowTooLarge);
            }
            "arr_2_7m_date" => {
                let req = QueryRequest::raw(
                    "SELECT array_fill(date '2026-01-01', ARRAY[2700000])".to_owned(),
                    Vec::new(),
                    DEFAULT_QUERY_TIMEOUT,
                );
                let err = connector.query(&ctx, &req, &mut sink).await.unwrap_err();
                assert_eq!(err.code, ConnectorErrorCode::RowTooLarge);
            }
            "empty_texts" => {
                let req = QueryRequest::raw(
                    "SELECT array_fill(''::text, ARRAY[4000000])".to_owned(),
                    Vec::new(),
                    DEFAULT_QUERY_TIMEOUT,
                );
                let err = connector.query(&ctx, &req, &mut sink).await.unwrap_err();
                assert_eq!(err.code, ConnectorErrorCode::RowTooLarge);
            }
            other => panic!("unknown subprocess mode: {other}"),
        }
        let peak_hwm = read_vm_hwm_kib();
        let delta_kib = peak_hwm.saturating_sub(start_hwm);
        println!(
            "pg_mem[{mode}]: start={:.1}MiB peak={:.1}MiB delta={:.1}MiB",
            start_hwm as f64 / 1024.0,
            peak_hwm as f64 / 1024.0,
            delta_kib as f64 / 1024.0,
        );
        assert!(
            delta_kib < 100 * 1024,
            "PostgreSQL {mode} exceeded 100 MiB delta: {} KiB",
            delta_kib
        );
        return;
    }

    let pg = PgContainer::start("postgres:19-alpine", Some(&["localhost", "127.0.0.1"])).await;
    let certs = pg.tls.as_ref().unwrap();
    let exe = std::env::current_exe().unwrap();

    for mode in [
        "4mb",
        "300mb",
        "null8m",
        "chr1",
        "arr_3m_6d",
        "arr_2m_2d",
        "arr_2_7m_date",
        "empty_texts",
    ] {
        let out = Command::new(&exe)
            .args([
                "--ignored",
                "--exact",
                "oversized_and_large_rows_stay_under_100_mib_and_tls_cancel_stops_query",
                "--nocapture",
            ])
            .env("D2D_PG_MEM_SUBPROCESS", mode)
            .env("D2D_PG_MEM_PORT", pg.port.to_string())
            .env("D2D_PG_MEM_CA", &certs.ca_pem)
            .output()
            .expect("spawn memory subprocess");
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            out.status.success(),
            "subprocess {mode} failed:\nstdout:\n{stdout}\nstderr:\n{stderr}"
        );
        print!("{stdout}");
    }

    // Verify TLS cancel_query_raw stops the query in pg_stat_activity within 2 seconds.
    let admin = pg.admin_client().await;
    let connector = PostgresConnector::new();
    let cfg = json!({
        "host": "localhost",
        "port": pg.port,
        "database": "analytics",
        "username": "postgres",
        "tls_mode": "require",
        "ca_cert": certs.ca_pem,
    });
    let secrets = SecretMap::from_pairs([("password", pg.admin_password.as_str())]);
    let cancel = CancellationToken::new();
    let cancel_trigger = cancel.clone();
    let ctx = ConnectorContext {
        project_id: Uuid::now_v7(),
        source_id: None,
        config: &cfg,
        secrets: &secrets,
        project_dir: None,
        cancel,
    };
    let marker = "d2d_pg_tls_cancel_marker";
    let pattern = format!("%{marker}%");
    let req = QueryRequest::raw(
        format!(
            "WITH RECURSIVE r(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM r WHERE n < 500000000) SELECT count(*), '{marker}' FROM r"
        ),
        Vec::new(),
        DEFAULT_QUERY_TIMEOUT,
    );
    let mut sink = CollectSink::new(ResultLimits::default());
    let query_fut = async {
        tokio::time::timeout(
            Duration::from_secs(6),
            connector.query(&ctx, &req, &mut sink),
        )
        .await
    };
    let monitor_fut = async {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            let active: i64 = admin
                .query_one(
                    "SELECT count(*) FROM pg_stat_activity WHERE state = 'active' AND query LIKE $1",
                    &[&pattern],
                )
                .await
                .unwrap()
                .get(0);
            if active > 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let t0 = Instant::now();
        cancel_trigger.cancel();
        t0
    };
    let (res, t0) = tokio::join!(query_fut, monitor_fut);
    assert_eq!(
        res.unwrap().unwrap_err().code,
        ConnectorErrorCode::Cancelled
    );
    let mut gone = false;
    while t0.elapsed() < Duration::from_secs(2) {
        let active: i64 = admin
            .query_one(
                "SELECT count(*) FROM pg_stat_activity WHERE state = 'active' AND query LIKE $1",
                &[&pattern],
            )
            .await
            .unwrap()
            .get(0);
        if active == 0 {
            gone = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    assert!(
        gone,
        "TLS cancel did not stop query in pg_stat_activity within 2s"
    );
    // The query ends also without the request, when the server sees that the client is gone. Only
    // the log says which of the two happened.
    let logs = Command::new("docker")
        .args(["logs", &pg.name])
        .output()
        .expect("docker logs");
    let logs = String::from_utf8_lossy(&logs.stderr);
    let lines: Vec<&str> = logs.lines().collect();
    assert!(
        lines.windows(2).any(|pair| {
            pair[0].contains("canceling statement due to user request") && pair[1].contains(marker)
        }),
        "the server got no request to cancel the query"
    );
}

#[tokio::test]
#[ignore = "requires Docker daemon"]
async fn cut_ends_the_query_in_the_database() {
    let pg = PgContainer::start("postgres:19-alpine", None).await;
    let admin = pg.admin_client().await;
    let connector = PostgresConnector::new();
    let cfg = json!({
        "host": "127.0.0.1",
        "port": pg.port,
        "database": "analytics",
        "username": "postgres",
        "tls_mode": "disable",
    });
    let secrets = SecretMap::from_pairs([("password", pg.admin_password.as_str())]);
    let ctx = ConnectorContext {
        project_id: Uuid::now_v7(),
        source_id: None,
        config: &cfg,
        secrets: &secrets,
        project_dir: None,
        cancel: CancellationToken::new(),
    };
    let marker = "d2d_pg_cut_ends_marker";
    let req = QueryRequest::raw(
        format!(
            "WITH RECURSIVE r(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM r WHERE n < 500000000) SELECT n, '{marker}' FROM r"
        ),
        Vec::new(),
        DEFAULT_QUERY_TIMEOUT,
    );
    let mut sink = CollectSink::new(ResultLimits {
        max_rows: 5,
        ..ResultLimits::default()
    });
    connector.query(&ctx, &req, &mut sink).await.unwrap();
    assert_eq!(sink.row_count(), 5);
    assert_eq!(sink.cut(), Some(CutReason::Rows));

    let pattern = format!("%{marker}%");
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut gone = false;
    while Instant::now() < deadline {
        let active: i64 = admin
            .query_one(
                "SELECT count(*) FROM pg_stat_activity WHERE state = 'active' AND query LIKE $1",
                &[&pattern],
            )
            .await
            .unwrap()
            .get(0);
        if active == 0 {
            gone = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(gone, "cut query stayed active in pg_stat_activity");
}

#[tokio::test]
#[ignore = "requires Docker daemon"]
async fn lost_client_ends_the_query_within_2_s() {
    let pg = PgContainer::start("postgres:19-alpine", None).await;
    let admin = pg.admin_client().await;
    let cfg = json!({
        "host": "127.0.0.1",
        "port": pg.port,
        "database": "analytics",
        "username": "postgres",
        "tls_mode": "disable",
    });
    let secrets = SecretMap::from_pairs([("password", pg.admin_password.as_str())]);

    // 1. Dropping the connector.query future stops the query immediately.
    let connector = PostgresConnector::new();
    let ctx = ConnectorContext {
        project_id: Uuid::now_v7(),
        source_id: None,
        config: &cfg,
        secrets: &secrets,
        project_dir: None,
        cancel: CancellationToken::new(),
    };
    let marker1 = "d2d_pg_drop_fut_marker";
    let pat1 = format!("%{marker1}%");
    let req1 = QueryRequest::raw(
        format!(
            "WITH RECURSIVE r(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM r WHERE n < 500000000) SELECT count(*), '{marker1}' FROM r"
        ),
        Vec::new(),
        DEFAULT_QUERY_TIMEOUT,
    );
    let mut sink = CollectSink::new(ResultLimits::default());
    {
        let fut = connector.query(&ctx, &req1, &mut sink);
        tokio::pin!(fut);
        tokio::select! {
            _ = &mut fut => panic!("slow query finished unexpectedly"),
            _ = async {
                for _ in 0..100 {
                    let active: i64 = admin
                        .query_one(
                            "SELECT count(*) FROM pg_stat_activity WHERE state = 'active' AND query LIKE $1",
                            &[&pat1],
                        )
                        .await
                        .unwrap()
                        .get(0);
                    if active > 0 { break; }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            } => {}
        }
    }
    let t_drop = Instant::now();
    let mut gone1 = false;
    while t_drop.elapsed() < Duration::from_secs(2) {
        let active: i64 = admin
            .query_one(
                "SELECT count(*) FROM pg_stat_activity WHERE state = 'active' AND query LIKE $1",
                &[&pat1],
            )
            .await
            .unwrap()
            .get(0);
        if active == 0 {
            gone1 = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(gone1, "dropped query future stayed active past 2s");

    // 2. Dropping the raw connection without any cancel packet still stops the query within 2s
    // via client_connection_check_interval = '1s'.
    let pg_cfg = PostgresConfig::parse(&cfg).unwrap();
    let mut raw_conn = data2dash_runner::connectors::postgres::tls::connect(
        &pg_cfg,
        pg.admin_password.as_str(),
        &CancellationToken::new(),
        Duration::from_secs(10),
    )
    .await
    .unwrap();
    let marker2 = "d2d_pg_lost_client_marker";
    let pat2 = format!("%{marker2}%");
    let query_handle = tokio::spawn(async move {
        let tx = data2dash_runner::connectors::postgres::tls::begin_read_only_tx(
            &mut raw_conn.client,
            Duration::from_secs(30),
        )
        .await
        .unwrap();
        let _ = tx
            .query_one(
                &format!(
                    "WITH RECURSIVE r(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM r WHERE n < 500000000) SELECT count(*), '{marker2}' FROM r"
                ),
                &[],
            )
            .await;
    });
    for _ in 0..100 {
        let active: i64 = admin
            .query_one(
                "SELECT count(*) FROM pg_stat_activity WHERE state = 'active' AND query LIKE $1",
                &[&pat2],
            )
            .await
            .unwrap()
            .get(0);
        if active > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    query_handle.abort();
    let _ = query_handle.await;

    let t_lost = Instant::now();
    let mut gone2 = false;
    while t_lost.elapsed() < Duration::from_secs(2) {
        let active: i64 = admin
            .query_one(
                "SELECT count(*) FROM pg_stat_activity WHERE state = 'active' AND query LIKE $1",
                &[&pat2],
            )
            .await
            .unwrap()
            .get(0);
        if active == 0 {
            gone2 = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        gone2,
        "lost PostgreSQL client query stayed active past 2s despite client_connection_check_interval"
    );
}

#[tokio::test]
#[ignore = "requires Docker daemon"]
async fn preview_100_4mb_rows_stays_bounded() {
    if let (Ok(port_str), Ok(mode)) = (
        std::env::var("D2D_PG_PREVIEW_MEM_PORT"),
        std::env::var("D2D_PG_PREVIEW_MEM_MODE"),
    ) {
        let port: u16 = port_str.parse().unwrap();
        let password = std::env::var("D2D_PG_PREVIEW_MEM_PASS").unwrap();
        let start_hwm = read_vm_hwm_kib();
        let connector = PostgresConnector::new();
        let cfg = json!({
            "host": "127.0.0.1",
            "port": port,
            "database": "analytics",
            "username": "postgres",
            "tls_mode": "disable",
        });
        let secrets = SecretMap::from_pairs([("password", password.as_str())]);
        let ctx = ConnectorContext {
            project_id: Uuid::now_v7(),
            source_id: None,
            config: &cfg,
            secrets: &secrets,
            project_dir: None,
            cancel: CancellationToken::new(),
        };
        let table_name = match mode.as_str() {
            "4mb" => "big_preview",
            "arr_6d_93" => "arr_6d_preview",
            "arr_2d_100" => "arr_2d_preview",
            "real_300k" => "real_300k_preview",
            "mat_512x512" => "mat_512_preview",
            other => panic!("unknown PG preview mode: {other}"),
        };
        let req = PreviewRequest {
            table: TableRef {
                database_name: "analytics".to_owned(),
                schema_name: "public".to_owned(),
                name: table_name.to_owned(),
            },
            page_size: 100,
            cursor: None,
            sort: Vec::new(),
        };
        let page = connector.preview_page(&ctx, &req).await.unwrap();
        let peak_hwm = read_vm_hwm_kib();
        let delta_kib = peak_hwm.saturating_sub(start_hwm);
        println!(
            "pg_preview[{mode}]: start={:.1}MiB peak={:.1}MiB delta={:.1}MiB rows={}",
            start_hwm as f64 / 1024.0,
            peak_hwm as f64 / 1024.0,
            delta_kib as f64 / 1024.0,
            page.rows.len(),
        );
        match mode.as_str() {
            "4mb" => {
                assert_eq!(page.rows.len(), 2);
                // The next page starts after the key of the last row that fits.
                let marker = r#"{"order":[["id",false]],"values":[{"text":"2"}]}"#;
                assert_eq!(
                    page.next_cursor,
                    Some(PageCursor::Keyset(marker.to_owned()))
                );
            }
            "arr_6d_93" => {
                assert!(!page.rows.is_empty());
            }
            "arr_2d_100" => {
                assert!(!page.rows.is_empty());
            }
            "real_300k" => {
                assert_eq!(page.rows.len(), 100);
                assert_eq!(page.next_cursor, None);
            }
            "mat_512x512" => {
                assert_eq!(page.rows.len(), 1);
                assert_eq!(page.next_cursor, None);
            }
            _ => unreachable!(),
        }
        assert!(
            delta_kib < 100 * 1024,
            "PostgreSQL preview[{mode}] exceeded 100 MiB delta: {delta_kib} KiB"
        );
        return;
    }

    let pg = PgContainer::start("postgres:19-alpine", None).await;
    let admin = pg.admin_client().await;
    admin
        .batch_execute(
            "CREATE TABLE big_preview(id INT PRIMARY KEY, body TEXT); \
             INSERT INTO big_preview SELECT i, repeat('x', 4194304) FROM generate_series(1, 105) AS i; \
             CREATE TABLE arr_6d_preview(id INT PRIMARY KEY, v INT[]); \
             INSERT INTO arr_6d_preview SELECT i, array_fill(1, ARRAY[8000,1,1,1,1,1]) FROM generate_series(1, 93) AS i; \
             CREATE TABLE arr_2d_preview(id INT PRIMARY KEY, v INT[]); \
             INSERT INTO arr_2d_preview SELECT i, array_fill(1, ARRAY[16000,1]) FROM generate_series(1, 100) AS i; \
             CREATE TABLE real_300k_preview(id INT PRIMARY KEY, v REAL[]); \
             INSERT INTO real_300k_preview SELECT i, CASE WHEN i = 50 THEN array_fill(1.5::real, ARRAY[300000]) ELSE ARRAY[1.0::real] END FROM generate_series(1, 100) AS i; \
             CREATE TABLE mat_512_preview(id INT PRIMARY KEY, v INT[]); \
             INSERT INTO mat_512_preview VALUES (1, array_fill(1, ARRAY[512,512]));",
        )
        .await
        .unwrap();

    let exe = std::env::current_exe().unwrap();
    for mode in ["4mb", "arr_6d_93", "arr_2d_100", "real_300k", "mat_512x512"] {
        let out = Command::new(&exe)
            .args([
                "--ignored",
                "--exact",
                "preview_100_4mb_rows_stays_bounded",
                "--nocapture",
            ])
            .env("D2D_PG_PREVIEW_MEM_PORT", pg.port.to_string())
            .env("D2D_PG_PREVIEW_MEM_PASS", pg.admin_password.as_str())
            .env("D2D_PG_PREVIEW_MEM_MODE", mode)
            .output()
            .expect("spawn preview memory subprocess");
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        print!("{stdout}");
        assert!(
            out.status.success(),
            "preview_100_4mb_rows_stays_bounded[{mode}] failed:\nstdout:\n{stdout}\nstderr:\n{stderr}"
        );
    }
}

#[tokio::test]
#[ignore = "requires Docker daemon"]
async fn session_styles_ignore_role_defaults_and_rare_arrays_decode_as_arrays() {
    let pg = PgContainer::start("postgres:19-alpine", None).await;
    let admin = pg.admin_client().await;
    let role_pass = "styled-role-pass";
    admin
        .batch_execute(&format!(
            "CREATE ROLE styled_ro WITH LOGIN PASSWORD '{role_pass}'; \
             GRANT USAGE ON SCHEMA public TO styled_ro; \
             ALTER ROLE styled_ro SET DateStyle = 'SQL, DMY'; \
             ALTER ROLE styled_ro SET IntervalStyle = 'postgres_verbose'; \
             ALTER ROLE styled_ro SET TimeZone = 'Asia/Ho_Chi_Minh';"
        ))
        .await
        .unwrap();

    let cfg = json!({
        "host": "127.0.0.1",
        "port": pg.port,
        "database": "analytics",
        "username": "styled_ro",
        "tls_mode": "disable",
    });
    let secrets = SecretMap::from_pairs([("password", role_pass)]);
    let ctx = ConnectorContext {
        project_id: Uuid::now_v7(),
        source_id: None,
        config: &cfg,
        secrets: &secrets,
        project_dir: None,
        cancel: CancellationToken::new(),
    };
    let connector = PostgresConnector::new();
    let mut sink = CollectSink::new(ResultLimits::default());
    let req = QueryRequest::raw(
        "SELECT \
              INTERVAL '1 year 2 mons 3 days 04:05:06' AS iv, \
              ARRAY[INTERVAL '1 day', NULL, INTERVAL '02:00:00'] AS iv_arr, \
              TIMESTAMPTZ '2026-01-31 13:05:00+07' AS tstz"
            .to_owned(),
        Vec::new(),
        DEFAULT_QUERY_TIMEOUT,
    );
    connector.query(&ctx, &req, &mut sink).await.unwrap();
    assert_eq!(sink.rows.len(), 1);
    let row = sink.row_json_values(0);
    assert_eq!(row[0], json!("1 year 2 mons 3 days 04:05:06"));
    assert_eq!(row[1], json!(["1 day", null, "02:00:00"]));
    assert_eq!(row[2], json!("2026-01-31T06:05:00Z"));
}

/// Reads all pages by their markers and returns the values of the column `key` in their order.
async fn keys_of_all_pages(
    connector: &PostgresConnector,
    ctx: &ConnectorContext<'_>,
    table: &str,
    sort: Option<(&str, SortDirection)>,
) -> Vec<String> {
    let mut request = PreviewRequest {
        table: TableRef {
            database_name: "analytics".to_owned(),
            schema_name: "public".to_owned(),
            name: table.to_owned(),
        },
        page_size: 7,
        cursor: None,
        sort: sort
            .map(|(column, direction)| SortSpec {
                column: column.to_owned(),
                direction,
            })
            .into_iter()
            .collect(),
    };
    let mut keys = Vec::new();
    loop {
        let page = connector.preview_page(ctx, &request).await.unwrap();
        keys.extend(
            json_rows(&page.rows)
                .iter()
                .map(|row| row[0].as_str().unwrap().to_owned()),
        );
        assert!(keys.len() <= 1_000, "the pages of {table} do not end");
        match page.next_cursor {
            None => return keys,
            Some(cursor @ PageCursor::Keyset(_)) => request.cursor = Some(cursor),
            Some(cursor) => panic!("{table} is not paged by its key: {cursor:?}"),
        }
    }
}

async fn verify_keyset_pages_on_image(image: &str) {
    let pg = PgContainer::start(image, None).await;
    let admin = pg.admin_client().await;
    admin
        .batch_execute(
            "
            CREATE TABLE pairs (
                id TEXT NOT NULL, a TEXT NOT NULL, b INT NOT NULL, note TEXT,
                PRIMARY KEY (a, b)
            );
            INSERT INTO pairs SELECT n::text, 'k''; -- ' || n % 7, n,
                CASE WHEN n % 3 = 0 THEN NULL ELSE 'v' || n % 11 END
                FROM generate_series(1, 200) n;
            CREATE INDEX ON pairs (note);

            CREATE TABLE \"Odd \"\"Name\" (
                \"Key;\" TEXT PRIMARY KEY, at TIMESTAMPTZ NOT NULL, amount NUMERIC(38,10) NOT NULL,
                big BIGINT NOT NULL, ratio FLOAT8 NOT NULL, raw BYTEA NOT NULL, body TEXT NOT NULL
            );
            INSERT INTO \"Odd \"\"Name\" SELECT md5(n::text),
                TIMESTAMPTZ '2026-01-01' + n % 9 * INTERVAL '1 microsecond',
                (n % 5)::numeric / 3, 9223372036854775000 + n % 4, (n % 6)::float8 / 7,
                decode(repeat('ab', 50000), 'hex'), repeat('é', 100000)
                FROM generate_series(1, 100) n;
            ",
        )
        .await
        .unwrap();

    let connector = PostgresConnector::new();
    let cfg = json!({
        "host": "127.0.0.1",
        "port": pg.port,
        "database": "analytics",
        "username": "postgres",
        "tls_mode": "disable",
    });
    let secrets = SecretMap::from_pairs([("password", pg.admin_password.as_str())]);
    let ctx = ConnectorContext {
        project_id: Uuid::now_v7(),
        source_id: None,
        config: &cfg,
        secrets: &secrets,
        project_dir: None,
        cancel: CancellationToken::new(),
    };
    let ordered = async |sql: String| -> Vec<String> {
        let rows = admin.query(&sql, &[]).await.unwrap();
        rows.iter().map(|row| row.get(0)).collect()
    };

    assert_eq!(
        keys_of_all_pages(&connector, &ctx, "pairs", None).await,
        ordered("SELECT id FROM pairs ORDER BY a, b".to_owned()).await
    );
    for direction in [SortDirection::Asc, SortDirection::Desc] {
        let way = if direction == SortDirection::Asc {
            "ASC"
        } else {
            "DESC"
        };
        // An indexed column that may be NULL, with many equal values.
        assert_eq!(
            keys_of_all_pages(&connector, &ctx, "pairs", Some(("note", direction))).await,
            ordered(format!(
                "SELECT id FROM pairs ORDER BY note {way}, a {way}, b {way}"
            ))
            .await
        );
        for column in ["at", "amount", "big", "ratio"] {
            let sort = Some((column, direction));
            assert_eq!(
                keys_of_all_pages(&connector, &ctx, "Odd \"Name", sort).await,
                ordered(format!(
                    "SELECT \"Key;\" FROM \"Odd \"\"Name\" ORDER BY {column} {way}, \"Key;\" {way}"
                ))
                .await,
                "{column} {way}"
            );
        }
    }

    // A long value is cut by the database, before it travels.
    let mut request = PreviewRequest {
        table: TableRef {
            database_name: "analytics".to_owned(),
            schema_name: "public".to_owned(),
            name: "Odd \"Name".to_owned(),
        },
        page_size: 1,
        cursor: None,
        sort: Vec::new(),
    };
    let page = connector.browse_page(&ctx, &request).await.unwrap();
    for cell in &json_rows(&page.rows)[0][5..] {
        let sent = cell.to_string().len();
        assert!((4_096..50_000).contains(&sent), "{sent}");
    }

    // A forged marker is refused, or its values stay values.
    request.table.name = "pairs".to_owned();
    for forged in [
        "1 OR 1=1",
        r#"{"order":[["a",false]],"values":[{"text":"x"}]}"#,
        r#"{"order":[["a",false],["b",false]],"values":[{"text":"x"},{"text":"not a number"}]}"#,
    ] {
        request.cursor = Some(PageCursor::Keyset(forged.to_owned()));
        let error = connector.preview_page(&ctx, &request).await.unwrap_err();
        assert_eq!(error.code, ConnectorErrorCode::InvalidConfig, "{forged}");
    }
    let injected = r#"{"order":[["a",false],["b",false]],"values":[{"text":"z'); DROP TABLE pairs; --"},{"text":"1"}]}"#;
    request.cursor = Some(PageCursor::Keyset(injected.to_owned()));
    let page = connector.preview_page(&ctx, &request).await.unwrap();
    assert!(page.rows.is_empty());
    assert_eq!(ordered("SELECT id FROM pairs".to_owned()).await.len(), 200);
}

#[tokio::test]
#[ignore = "requires Docker daemon"]
async fn preview_pages_go_on_by_key_on_postgres_14() {
    verify_keyset_pages_on_image("postgres:14-alpine").await;
}

#[tokio::test]
#[ignore = "requires Docker daemon"]
async fn preview_pages_go_on_by_key_on_postgres_19() {
    verify_keyset_pages_on_image("postgres:19-alpine").await;
}

#[tokio::test]
#[ignore = "requires Docker daemon"]
async fn quotes_in_values_do_not_change_the_query() {
    use data2dash_protocol::queries::{DateRange, ParamValue, RunParams};
    use data2dash_runner::queries::params::bind_query;
    use data2dash_sqlguard::Dialect;
    use std::collections::BTreeMap;
    use time::{Date, Month};

    let pg = PgContainer::start("postgres:19-alpine", None).await;
    let admin = pg.admin_client().await;
    admin
        .batch_execute(
            "CREATE TABLE events (id INT PRIMARY KEY, name TEXT NOT NULL, occurred_at TIMESTAMPTZ NOT NULL);
             INSERT INTO events VALUES
                 (1, 'Alice', '2026-12-31T00:00:00Z'),
                 (2, 'Bob', '2026-12-31T23:59:59.999Z'),
                 (3, 'Carol', '2027-01-01T00:00:00Z');
             CREATE ROLE param_ro LOGIN PASSWORD 'param-ro-pass';
             GRANT USAGE ON SCHEMA public TO param_ro;
             GRANT SELECT ON events TO param_ro;",
        )
        .await
        .unwrap();

    let cfg = json!({
        "host": "127.0.0.1",
        "port": pg.port,
        "database": "analytics",
        "username": "param_ro",
        "tls_mode": "disable",
    });
    let secrets = SecretMap::from_pairs([("password", "param-ro-pass")]);
    let ctx = ConnectorContext {
        project_id: Uuid::now_v7(),
        source_id: None,
        config: &cfg,
        secrets: &secrets,
        project_dir: None,
        cancel: CancellationToken::new(),
    };
    let connector = PostgresConnector::new();

    let hostile = [
        "x' OR '1'='1",
        "\"",
        "`",
        "\\",
        "\\'",
        "'; DROP TABLE events; --",
        "$1",
        ":other",
        "?",
        "/*",
        "Nguyễn Thị Ánh",
    ];
    for val in hostile {
        let mut values = BTreeMap::new();
        values.insert("v".to_owned(), ParamValue::Text(val.to_owned()));

        let bound_echo = bind_query(
            "SELECT :v::text",
            Dialect::PostgreSql,
            &RunParams {
                values: values.clone(),
                date_range: None,
            },
        )
        .unwrap();
        let mut echo_sink = CollectSink::new(ResultLimits::default());
        connector
            .query(
                &ctx,
                &QueryRequest::checked(bound_echo.query, bound_echo.params, DEFAULT_QUERY_TIMEOUT),
                &mut echo_sink,
            )
            .await
            .unwrap();
        assert_eq!(echo_sink.row_json_values(0)[0], json!(val));

        let bound_filter = bind_query(
            "SELECT id FROM events WHERE name = :v",
            Dialect::PostgreSql,
            &RunParams {
                values,
                date_range: None,
            },
        )
        .unwrap();
        let mut filter_sink = CollectSink::new(ResultLimits::default());
        connector
            .query(
                &ctx,
                &QueryRequest::checked(
                    bound_filter.query,
                    bound_filter.params,
                    DEFAULT_QUERY_TIMEOUT,
                ),
                &mut filter_sink,
            )
            .await
            .unwrap();
        assert_eq!(filter_sink.row_count(), 0);
    }

    // Last day of year included up to 23:59:59.999Z, and prepare_typed allows DATE + INTERVAL.
    let bound_range = bind_query(
        "SELECT id, (:date_from + interval '1 day')::date FROM events \
         WHERE occurred_at >= :date_from AND occurred_at < :date_before ORDER BY id",
        Dialect::PostgreSql,
        &RunParams {
            values: BTreeMap::new(),
            date_range: Some(DateRange {
                from: Date::from_calendar_date(2026, Month::December, 31).unwrap(),
                to: Date::from_calendar_date(2026, Month::December, 31).unwrap(),
            }),
        },
    )
    .unwrap();
    let mut range_sink = CollectSink::new(ResultLimits::default());
    connector
        .query(
            &ctx,
            &QueryRequest::checked(bound_range.query, bound_range.params, DEFAULT_QUERY_TIMEOUT),
            &mut range_sink,
        )
        .await
        .unwrap();
    assert_eq!(
        range_sink.all_json_rows(),
        vec![
            vec![json!("1"), json!("2027-01-01")],
            vec![json!("2"), json!("2027-01-01")],
        ]
    );
}

#[tokio::test]
#[ignore = "requires Docker daemon"]
async fn queries_stop_on_cancel_lost_call_and_sigterm() {
    use std::process::Stdio;
    use std::sync::Arc;

    use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64_STANDARD};
    use bytes::Bytes;
    use data2dash_protocol::{
        Handlers, Item, Peer,
        handshake::{AuthChannel, receive_hello, send},
        identity::{Base64, Challenge},
        limits::Timing,
        message::Welcome,
        queries::{
            CancelAnswer, CancelQuery, EndState, QueryPlan, RunEvent, RunOwner, RunParams, RunQuery,
        },
        sources::{PutSourceSecret, SealedSecret, secret_aad},
        transport::{CloseReason, Frame, Transport, TransportError},
    };
    use data2dash_runner::{
        agents::{Agents, Chats, TurnLimits},
        connect::ServerAddress,
        connectors::ConnectorRegistry,
        connectors::source_secrets::SourceSecrets,
        features::{self, FeatureContext},
        files::Files,
        identity::IdentityFiles,
        layout::DataLayout,
        projects::ProjectRegistry,
        queries::Engine as QueryEngine,
        scripts::unavailable_for_context,
        secrets::SecretStore,
    };
    use futures_util::{SinkExt, StreamExt, stream};
    use hpke::{
        Deserializable, OpModeS, Serializable, aead::AesGcm256, kdf::HkdfSha256,
        kem::X25519HkdfSha256, single_shot_seal,
    };
    use serde::Serialize;
    use tokio::{net::TcpListener, sync::mpsc};
    use tokio_tungstenite::{accept_async, tungstenite::Message as WsMessage};
    use tokio_util::sync::PollSender;

    async fn active_sleep_count(admin: &tokio_postgres::Client) -> i64 {
        let row = admin
            .query_one(
                "SELECT count(*)::bigint FROM pg_stat_activity \
                 WHERE state = 'active' AND query LIKE '%RECURSIVE%' AND pid <> pg_backend_pid()",
                &[],
            )
            .await
            .unwrap();
        row.get(0)
    }

    async fn wait_for_sleep_count(admin: &tokio_postgres::Client, want: i64, limit: Duration) {
        let deadline = Instant::now() + limit;
        loop {
            if active_sleep_count(admin).await == want {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for pg_stat_activity slow query count == {want}"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    fn seal_pg_secret(
        pub_keys: &data2dash_protocol::identity::PublicKeys,
        project_id: Uuid,
        host: &str,
        port: u16,
    ) -> SealedSecret {
        let content = json!({
            "secrets": { "password": "qstop-ro-pass" },
            "destination": {
                "host": host,
                "port": port,
                "database": "analytics",
                "tls_mode": "disable",
            },
        });
        let pk = <X25519HkdfSha256 as hpke::Kem>::PublicKey::from_bytes(&pub_keys.sealing_key.0)
            .unwrap();
        let aad = secret_aad(pub_keys, project_id, "postgres");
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

    let pg = PgContainer::start("postgres:19-alpine", None).await;
    let admin = pg.admin_client().await;
    admin
        .batch_execute("CREATE ROLE qstop_ro LOGIN PASSWORD 'qstop-ro-pass';")
        .await
        .unwrap();

    let cfg = json!({
        "host": "127.0.0.1",
        "port": pg.port,
        "database": "analytics",
        "username": "qstop_ro",
        "tls_mode": "disable",
    });

    // ------------------------------------------------------------------------
    // Part 1 & 2: cancel & lost call over Peer
    // ------------------------------------------------------------------------
    let dir = TempDir::new("pg-qstop-peer");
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
    registry.register(Arc::new(PostgresConnector::new()));
    let files = Files::for_tests(&layout, &projects);
    let queries = Arc::new(QueryEngine::open(layout.results_dir()).unwrap());
    let handlers = Arc::new(features::handlers(FeatureContext {
        identity: identity.clone(),
        source_secrets: Arc::new(SourceSecrets::new(secrets)),
        projects,
        connectors: Arc::new(registry),
        files,
        agents: Arc::new(Agents::new(
            layout.clone(),
            Chats::open(&layout).unwrap(),
            TurnLimits::default(),
            Vec::new(),
        )),
        scripts: unavailable_for_context(
            &layout,
            data2dash_runner::launcher::UserSwitch::CurrentUser,
        ),
        queries,
    }));

    let (a_tx, mut b_rx) = mpsc::channel(32);
    let (b_tx, mut a_rx) = mpsc::channel(32);
    let t_a = Transport::new(
        PollSender::new(a_tx).sink_map_err(|_| TransportError::Lost),
        stream::poll_fn(move |cx| a_rx.poll_recv(cx).map(|item| item.map(Ok))),
    );
    let t_b = Transport::new(
        PollSender::new(b_tx).sink_map_err(|_| TransportError::Lost),
        stream::poll_fn(move |cx| b_rx.poll_recv(cx).map(|item| item.map(Ok))),
    );
    let (peer, client_conn) = Peer::new(t_a, 1, Arc::new(Handlers::new()), Timing::default());
    let (_server_peer, server_conn) = Peer::new(t_b, 1, handlers, Timing::default());
    tokio::spawn(client_conn.run());
    tokio::spawn(server_conn.run());

    let project_id = Uuid::now_v7();
    let source_id = Uuid::now_v7();
    peer.call(
        PutSourceSecret {
            idempotency_key: Uuid::now_v7(),
            project_id,
            source_id,
            kind: "postgres".to_owned(),
            config: cfg.clone(),
            sealed_secret: seal_pg_secret(identity.public(), project_id, "127.0.0.1", pg.port),
        },
        Duration::from_secs(10),
    )
    .await
    .unwrap()
    .answer()
    .await
    .unwrap();

    let slow_sql = "WITH RECURSIVE r AS (SELECT 1 AS n UNION ALL SELECT n + 1 FROM r WHERE n < 400) \
         SELECT COUNT(*) FROM r a JOIN r b ON 1 = 1 JOIN r c ON 1 = 1 JOIN r d ON 1 = 1";
    let sleep_plan = serde_json::to_vec(&QueryPlan::Source {
        source_id,
        kind: "postgres".to_owned(),
        config: cfg.clone(),
        sql: slow_sql.to_owned(),
        params: RunParams::default(),
    })
    .unwrap();

    // Explicit cancel: cancel returns ONLY after PG query is gone.
    let cancel_run_id = Uuid::now_v7();
    let call_cancel = peer
        .call(
            RunQuery {
                run_id: cancel_run_id,
                project_id,
                owner: RunOwner::System,
                timeout_secs: 30,
                max_rows: 100,
                max_bytes: 1024 * 1024,
            },
            Duration::from_secs(20),
        )
        .await
        .unwrap();
    call_cancel
        .send(Bytes::from(sleep_plan.clone()))
        .await
        .unwrap();
    call_cancel.end_input().await.unwrap();
    assert!(matches!(
        call_cancel.next().await.unwrap(),
        Some(Item::Event(RunEvent::Running))
    ));
    wait_for_sleep_count(&admin, 1, Duration::from_secs(5)).await;

    let cancel_started = Instant::now();
    let ans: CancelAnswer = peer
        .call(
            CancelQuery {
                project_id,
                run_id: cancel_run_id,
            },
            Duration::from_secs(10),
        )
        .await
        .unwrap()
        .answer()
        .await
        .unwrap();
    assert!(ans.found);
    assert!(cancel_started.elapsed() < Duration::from_secs(3));
    assert_eq!(active_sleep_count(&admin).await, 0);
    let end_cancelled = call_cancel.answer().await.unwrap();
    assert_eq!(end_cancelled.state, EndState::Cancelled);

    // Lost call: dropping the RunQuery call stops the PG query within 2s.
    let lost_run_id = Uuid::now_v7();
    let call_lost = peer
        .call(
            RunQuery {
                run_id: lost_run_id,
                project_id,
                owner: RunOwner::System,
                timeout_secs: 30,
                max_rows: 100,
                max_bytes: 1024 * 1024,
            },
            Duration::from_secs(20),
        )
        .await
        .unwrap();
    call_lost
        .send(Bytes::from(sleep_plan.clone()))
        .await
        .unwrap();
    call_lost.end_input().await.unwrap();
    assert!(matches!(
        call_lost.next().await.unwrap(),
        Some(Item::Event(RunEvent::Running))
    ));
    wait_for_sleep_count(&admin, 1, Duration::from_secs(5)).await;
    drop(call_lost);
    wait_for_sleep_count(&admin, 0, Duration::from_secs(2)).await;

    // ------------------------------------------------------------------------
    // Part 3: SIGTERM on real data2dash-runner process ends PG query before exit
    // ------------------------------------------------------------------------
    let runner_dir = TempDir::new("pg-qstop-proc");
    let proc_layout = DataLayout::init(&runner_dir.0, None).unwrap();
    let id_files = IdentityFiles::open(proc_layout.root()).unwrap();
    let proc_identity = id_files.identity().unwrap();
    id_files
        .save_runner_id(&proc_identity, Uuid::now_v7())
        .unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ws_port = listener.local_addr().unwrap().port();
    let server_url = format!("http://127.0.0.1:{ws_port}");
    let platform = ServerAddress::parse(&server_url).unwrap().to_string();

    let mut child = Command::new(env!("CARGO_BIN_EXE_data2dash-runner"))
        .env_clear()
        .env("D2D_SERVER_URL", &server_url)
        .env("D2D_DATA_DIR", &runner_dir.0)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();

    let (tcp, _) = listener.accept().await.unwrap();
    let ws = accept_async(tcp).await.unwrap();
    let (ws_sink, ws_stream) = ws.split();
    let mapped_sink =
        ws_sink
            .sink_map_err(|_| TransportError::Lost)
            .with(|frame: Frame| async move {
                Ok::<WsMessage, TransportError>(match frame {
                    Frame::Text(t) => WsMessage::Text(t.into()),
                    Frame::Binary(b) => WsMessage::Binary(b),
                    Frame::Ping => WsMessage::Ping(Bytes::new()),
                    Frame::Pong => WsMessage::Pong(Bytes::new()),
                    Frame::Close(_) => WsMessage::Close(None),
                })
            });
    let mapped_stream = ws_stream.filter_map(|res| async move {
        match res {
            Ok(WsMessage::Text(t)) => Some(Ok(Frame::Text(t.to_string()))),
            Ok(WsMessage::Binary(b)) => Some(Ok(Frame::Binary(b))),
            Ok(WsMessage::Ping(_)) => Some(Ok(Frame::Ping)),
            Ok(WsMessage::Pong(_)) => Some(Ok(Frame::Pong)),
            Ok(WsMessage::Close(_)) => None,
            Ok(_) => None,
            Err(_) => Some(Err(TransportError::Lost)),
        }
    });
    let mut transport = Transport::new(mapped_sink, mapped_stream);
    let hello = receive_hello(&mut transport).await.unwrap();
    let mut auth = AuthChannel::new(&mut transport);
    #[derive(Serialize)]
    struct RawChallenge<'a> {
        #[serde(flatten)]
        inner: &'a Challenge,
    }
    let ch = Challenge {
        platform,
        nonce: Base64([9u8; 32]),
    };
    auth.send(&RawChallenge { inner: &ch }).await.unwrap();
    let _proof: serde_json::Value = auth.receive().await.unwrap();
    send(
        &mut transport,
        &Welcome {
            version: hello.versions.max,
        },
    )
    .await
    .unwrap();
    let (proc_peer, proc_conn) = Peer::new(
        transport,
        hello.versions.max,
        Arc::new(Handlers::new()),
        Timing::default(),
    );
    tokio::spawn(proc_conn.run());

    let proc_project = Uuid::now_v7();
    let proc_source = Uuid::now_v7();
    proc_peer
        .call(
            PutSourceSecret {
                idempotency_key: Uuid::now_v7(),
                project_id: proc_project,
                source_id: proc_source,
                kind: "postgres".to_owned(),
                config: cfg.clone(),
                sealed_secret: seal_pg_secret(
                    proc_identity.public(),
                    proc_project,
                    "127.0.0.1",
                    pg.port,
                ),
            },
            Duration::from_secs(10),
        )
        .await
        .unwrap()
        .answer()
        .await
        .unwrap();

    let proc_plan = serde_json::to_vec(&QueryPlan::Source {
        source_id: proc_source,
        kind: "postgres".to_owned(),
        config: cfg,
        sql: slow_sql.to_owned(),
        params: RunParams::default(),
    })
    .unwrap();
    let sig_call = proc_peer
        .call(
            RunQuery {
                run_id: Uuid::now_v7(),
                project_id: proc_project,
                owner: RunOwner::System,
                timeout_secs: 30,
                max_rows: 100,
                max_bytes: 1024 * 1024,
            },
            Duration::from_secs(20),
        )
        .await
        .unwrap();
    sig_call.send(Bytes::from(proc_plan)).await.unwrap();
    sig_call.end_input().await.unwrap();
    assert!(matches!(
        sig_call.next().await.unwrap(),
        Some(Item::Event(RunEvent::Running))
    ));
    wait_for_sleep_count(&admin, 1, Duration::from_secs(5)).await;

    let status = Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .status()
        .unwrap();
    assert!(status.success());

    let wait_res = tokio::task::spawn_blocking(move || child.wait())
        .await
        .unwrap()
        .unwrap();
    assert!(wait_res.success(), "runner exited with {wait_res}");
    assert_eq!(active_sleep_count(&admin).await, 0);
    proc_peer.close(CloseReason::new(CloseReason::STOPPING, "test done"));
}

#[tokio::test]
#[ignore = "requires docker"]
async fn postgres_i2_timeout_i3_i4_parameter_matrix_and_minor4_cancel_unconfirmed() {
    use data2dash_protocol::queries::{ParamValue, RunParams};
    use data2dash_runner::queries::params::{Dialect, bind_query};
    use std::{collections::BTreeMap, sync::Arc};
    use tokio::io::AsyncWriteExt;

    let pg = PgContainer::start("postgres:19-alpine", None).await;
    {
        let admin = pg.admin_client().await;
        admin
            .batch_execute(
                "CREATE TABLE public.matrix (
                    id INTEGER PRIMARY KEY,
                    i_col INTEGER NOT NULL,
                    bi_col BIGINT NOT NULL,
                    num_col NUMERIC(18,2) NOT NULL,
                    dbl_col DOUBLE PRECISION NOT NULL,
                    flt_col REAL NOT NULL,
                    txt_col TEXT NOT NULL,
                    date_col DATE NOT NULL,
                    ts_col TIMESTAMP NOT NULL,
                    tstz_col TIMESTAMPTZ NOT NULL,
                    bool_col BOOLEAN NOT NULL
                );
                INSERT INTO public.matrix VALUES (
                    1, 10, 9007199254740993, 12.50, 2.5, 2.5, 'alpha',
                    '2026-01-31', '2026-01-31 05:30:00', '2026-01-31 12:30:00+07:00', true
                ), (
                    2, 90, 100, 90.00, 9.5, 9.5, 'beta',
                    '2026-02-01', '2026-02-01 00:00:00', '2026-02-01 00:00:00+00:00', false
                );
                CREATE ROLE ro_user LOGIN PASSWORD 'ro-pass';
                GRANT SELECT ON public.matrix TO ro_user;",
            )
            .await
            .unwrap();
    }

    let pg_conn = PostgresConnector::new();
    let cfg = json!({
        "host": "127.0.0.1",
        "port": pg.port,
        "database": "analytics",
        "username": "ro_user",
        "tls_mode": "disable",
        "query_timeout_secs": 1,
    });
    let secrets = SecretMap::from_pairs([("password", "ro-pass")]);
    let ctx = ConnectorContext {
        project_id: Uuid::now_v7(),
        source_id: None,
        config: &cfg,
        secrets: &secrets,
        project_dir: None,
        cancel: CancellationToken::new(),
    };

    // I2: Run timeout sets PG statement_timeout to 90s (90000ms) even when source query_timeout_secs = 1.
    let mut t_sink = CollectSink::new(ResultLimits::default());
    pg_conn
        .query(
            &ctx,
            &QueryRequest::raw(
                "SELECT setting FROM pg_settings WHERE name = 'statement_timeout'".to_owned(),
                Vec::new(),
                Duration::from_secs(90),
            ),
            &mut t_sink,
        )
        .await
        .unwrap();
    let timeout_ms: u64 = t_sink.row_json_values(0)[0]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    assert!(
        (60_000..=90_000).contains(&timeout_ms),
        "expected PG statement_timeout near 90000ms (remaining after connect), got {timeout_ms}"
    );

    // I3 & I4: Parameter-type vs column-type matrix on real PG 19.
    let cols = [
        "i_col", "bi_col", "num_col", "dbl_col", "flt_col", "txt_col", "date_col", "ts_col",
        "tstz_col", "bool_col",
    ];
    type MatrixCase<'a> = (&'a str, ParamValue, Vec<(&'a str, usize)>);
    let params_matrix: Vec<MatrixCase<'_>> = vec![
        ("null", ParamValue::Null, vec![]),
        (
            "text_alpha",
            ParamValue::Text("alpha".to_owned()),
            vec![("txt_col", 1)],
        ),
        (
            "integer_10",
            ParamValue::Integer("10".to_owned()),
            vec![("i_col", 1)],
        ),
        (
            "decimal_2_5",
            ParamValue::Decimal("2.5".to_owned()),
            vec![("dbl_col", 1), ("flt_col", 1)],
        ),
        (
            "decimal_12_50",
            ParamValue::Decimal("12.50".to_owned()),
            vec![("num_col", 1)],
        ),
        (
            "decimal_i64_exact",
            ParamValue::Decimal("9007199254740993".to_owned()),
            vec![("bi_col", 1)],
        ),
        (
            "bool_true",
            ParamValue::Boolean(true),
            vec![("bool_col", 1)],
        ),
        (
            "date_jan31",
            ParamValue::Date("2026-01-31".to_owned()),
            vec![("date_col", 1)],
        ),
        (
            "ts_naive",
            ParamValue::Timestamp("2026-01-31T05:30:00".to_owned()),
            vec![("ts_col", 1), ("tstz_col", 1)],
        ),
        (
            "ts_offset",
            ParamValue::Timestamp("2026-01-31 12:30:00+07:00".to_owned()),
            vec![("ts_col", 1), ("tstz_col", 1)],
        ),
    ];

    for (pname, pval, expected_matches) in params_matrix {
        for col in cols {
            let expected = expected_matches
                .iter()
                .find(|(c, _)| *c == col)
                .map(|(_, n)| *n);
            let bound = bind_query(
                &format!("SELECT id FROM public.matrix WHERE {col} = :p"),
                Dialect::PostgreSql,
                &RunParams {
                    values: BTreeMap::from([("p".to_owned(), pval.clone())]),
                    date_range: None,
                },
            )
            .unwrap();
            let mut sink = CollectSink::new(ResultLimits::default());
            let res = pg_conn
                .query(
                    &ctx,
                    &QueryRequest::checked(bound.query, bound.params, DEFAULT_QUERY_TIMEOUT),
                    &mut sink,
                )
                .await;
            match (res, expected) {
                (Ok(()), Some(exp)) => assert_eq!(
                    sink.row_count(),
                    exp as u64,
                    "PG matrix ({pname} vs {col}) returned {} rows, expected {exp}",
                    sink.row_count()
                ),
                (Ok(()), None) => assert_eq!(
                    sink.row_count(),
                    0,
                    "PG matrix ({pname} vs {col}) returned wrong rows: {:?}",
                    sink.rows
                ),
                (Err(e), None) => {
                    assert!(
                        matches!(
                            e.code,
                            ConnectorErrorCode::SyntaxError
                                | ConnectorErrorCode::ValueError
                                | ConnectorErrorCode::InvalidConfig
                        ),
                        "PG unexpected error {:?} for ({pname} vs {col})",
                        e
                    );
                }
                (Err(e), Some(exp)) => panic!(
                    "PG matrix ({pname} vs {col}) failed instead of returning {exp} rows: {e:?}"
                ),
            }
        }
    }

    // I4: Decimal parameter compared against DOUBLE PRECISION, REAL, and BIGINT with `>`.
    for cond in ["dbl_col > :v", "flt_col > :v", "bi_col > :v"] {
        let bound_gt = bind_query(
            &format!("SELECT id FROM public.matrix WHERE {cond} ORDER BY id"),
            Dialect::PostgreSql,
            &RunParams {
                values: BTreeMap::from([("v".to_owned(), ParamValue::Decimal("0.75".to_owned()))]),
                date_range: None,
            },
        )
        .unwrap();
        let mut gt_sink = CollectSink::new(ResultLimits::default());
        pg_conn
            .query(
                &ctx,
                &QueryRequest::checked(bound_gt.query, bound_gt.params, DEFAULT_QUERY_TIMEOUT),
                &mut gt_sink,
            )
            .await
            .unwrap();
        assert_eq!(gt_sink.row_count(), 2, "expected 2 rows for {cond}");
    }

    // Minor 4: Main connection lost during cancel (and CancelRequest fails) reports
    // cancel_unconfirmed, never Cancelled.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy_port = listener.local_addr().unwrap().port();
    let drop_proxy = Arc::new(tokio::sync::Notify::new());
    let drop_proxy_srv = drop_proxy.clone();
    let target_port = pg.port;
    let proxy_task = tokio::spawn(async move {
        let (mut client_sock, _) = listener.accept().await.unwrap();
        // Drop listener right after first connection so CancelRequest cannot connect!
        drop(listener);
        let mut upstream_sock = tokio::net::TcpStream::connect(("127.0.0.1", target_port))
            .await
            .unwrap();
        let (mut cr, mut cw) = client_sock.split();
        let (mut ur, mut uw) = upstream_sock.split();
        tokio::select! {
            _ = tokio::io::copy(&mut cr, &mut uw) => {}
            _ = tokio::io::copy(&mut ur, &mut cw) => {}
            () = drop_proxy_srv.notified() => {
                let _ = cw.shutdown().await;
            }
        }
    });

    let proxy_cfg = json!({
        "host": "127.0.0.1",
        "port": proxy_port,
        "database": "analytics",
        "username": "ro_user",
        "tls_mode": "disable",
    });
    let cancel_token = CancellationToken::new();
    let proxy_ctx = ConnectorContext {
        project_id: Uuid::now_v7(),
        source_id: None,
        config: &proxy_cfg,
        secrets: &secrets,
        project_dir: None,
        cancel: cancel_token.clone(),
    };
    let slow_sql = "WITH RECURSIVE r AS (SELECT 1 AS n UNION ALL SELECT n + 1 FROM r WHERE n < 400) \
         SELECT COUNT(*) FROM r a JOIN r b ON 1 = 1 JOIN r c ON 1 = 1 JOIN r d ON 1 = 1";
    let mut slow_sink = CollectSink::new(ResultLimits::default());
    let admin = pg.admin_client().await;
    let cancel_fut = async {
        // Wait until the slow query actually appears on PG, then cancel + sever TCP proxy.
        for _ in 0..50 {
            let n: i64 = admin
                .query_one(
                    "SELECT COUNT(*) FROM pg_stat_activity WHERE usename = 'ro_user' AND state = 'active' AND query LIKE '%RECURSIVE%'",
                    &[],
                )
                .await
                .unwrap()
                .get(0);
            if n >= 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        cancel_token.cancel();
        drop_proxy.notify_waiters();
    };
    let slow_req = QueryRequest::raw(slow_sql.to_owned(), Vec::new(), Duration::from_secs(30));
    let (q_res, ()) = tokio::join!(
        pg_conn.query(&proxy_ctx, &slow_req, &mut slow_sink),
        cancel_fut
    );
    let q_err = q_res.unwrap_err();
    assert!(
        q_err.is_cancel_unconfirmed(),
        "expected cancel_unconfirmed when PG socket breaks mid-cancel, got: {q_err:?}"
    );
    proxy_task.abort();
    let _ = admin
        .batch_execute(
            "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE usename = 'ro_user' AND pid <> pg_backend_pid()",
        )
        .await;
}
