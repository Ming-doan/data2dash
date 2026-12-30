use std::{
    collections::HashSet,
    fs,
    net::TcpListener,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
    time::{Duration, Instant},
};

use base64::{Engine as _, prelude::BASE64_STANDARD};
use data2dash_protocol::{
    CallError, Failure, Item, Peer,
    identity::Base64,
    limits::Timing,
    sources::{
        CanonicalType, ConnectorErrorCode, DiscoverSource, DiscoveredTable, ListConnectors,
        PutSourceSecret, SealedSecret, TableKind, TestSource, WarningCode, secret_aad,
    },
    transport::Transport,
};
use data2dash_runner::{
    agents::{Agents, Chats, TurnLimits},
    connectors::{
        CollectSink, Connector, ConnectorContext, ConnectorError, ConnectorRegistry,
        DEFAULT_QUERY_TIMEOUT, DiscoverSink, PageCursor, PreviewRequest, QueryParam, QueryRequest,
        ResultLimits, SecretMap, SortDirection, SortSpec, TableRef,
        conformance::{
            BadCredentials, ConformanceFixture, assert_query_error_never_leaks_row_value,
            json_rows, run_conformance_suite,
        },
        mysql::{
            MysqlConnector,
            config::MysqlConfig,
            session::{map_driver_error, open_readonly_session},
        },
        source_secrets::SourceSecrets,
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
use mysql_async::{Conn, OptsBuilder, SslOpts, prelude::Queryable};
use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, IsCa, KeyPair, SanType};
use serde_json::{Map, Value, json};
use tokio::sync::mpsc;
use tokio_util::sync::{CancellationToken, PollSender};
use uuid::Uuid;

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("d2d-mysql-{tag}-{}", Uuid::now_v7().simple()));
        fs::create_dir_all(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct TlsBundle {
    _dir: TempDir,
    cert_dir: PathBuf,
    ca_pem: String,
    wrong_ca_pem: String,
}

fn generate_tls_bundle(tag: &str) -> TlsBundle {
    let dir = TempDir::new(tag);

    let mut ca_params = CertificateParams::new(vec!["d2d-test-ca".to_owned()]).unwrap();
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let ca_key = KeyPair::generate().unwrap();
    let ca = CertifiedIssuer::self_signed(ca_params, ca_key).unwrap();
    let ca_pem = ca.pem();

    let mut wrong_ca_params = CertificateParams::new(vec!["wrong-ca".to_owned()]).unwrap();
    wrong_ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let wrong_ca_key = KeyPair::generate().unwrap();
    let wrong_ca_pem = wrong_ca_params.self_signed(&wrong_ca_key).unwrap().pem();

    let mut leaf_params = CertificateParams::default();
    leaf_params.subject_alt_names = vec![
        SanType::DnsName("db.example.com".try_into().unwrap()),
        SanType::DnsName("localhost".try_into().unwrap()),
        SanType::IpAddress("127.0.0.1".parse().unwrap()),
        SanType::IpAddress("::1".parse().unwrap()),
    ];
    let leaf_key = KeyPair::generate().unwrap();
    let leaf_cert = leaf_params.signed_by(&leaf_key, &ca).unwrap();

    let ca_path = dir.path().join("ca.pem");
    let cert_path = dir.path().join("server-cert.pem");
    let key_path = dir.path().join("server-key.pem");
    fs::write(&ca_path, &ca_pem).unwrap();
    fs::write(&cert_path, leaf_cert.pem()).unwrap();
    fs::write(&key_path, leaf_key.serialize_pem()).unwrap();
    for p in [&ca_path, &cert_path, &key_path] {
        fs::set_permissions(p, fs::Permissions::from_mode(0o644)).unwrap();
    }

    let cert_dir = dir.path().to_owned();
    TlsBundle {
        _dir: dir,
        cert_dir,
        ca_pem,
        wrong_ca_pem,
    }
}

fn pick_test_port() -> u16 {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.local_addr().unwrap().port()
}

struct MysqlContainer {
    name: String,
    port: u16,
    tls: TlsBundle,
    root_password: String,
    is_mariadb: bool,
}

impl Drop for MysqlContainer {
    fn drop(&mut self) {
        let _ = Command::new("docker")
            .args(["rm", "-f", "-v", &self.name])
            .output();
    }
}

impl MysqlContainer {
    async fn start(image: &str) -> Self {
        Self::start_with_args(image, &[]).await
    }

    async fn start_with_args(image: &str, extra_args: &[&str]) -> Self {
        let tag = image.replace([':', '/', '.'], "-");
        let name = format!("d2d-mysql-{tag}-{}", Uuid::now_v7().simple());
        let port = pick_test_port();
        let tls = generate_tls_bundle(&tag);
        let root_password = "testrootpw".to_owned();
        let is_mariadb = image.contains("mariadb");

        let mut cmd = Command::new("docker");
        cmd.args([
            "run",
            "-d",
            "--rm",
            "--memory",
            "1g",
            "--name",
            &name,
            "-p",
            &format!("127.0.0.1:{port}:3306"),
            "-v",
            &format!("{}:/etc/d2d-tls:ro", tls.cert_dir.display()),
            "-e",
            &format!("MYSQL_ROOT_PASSWORD={root_password}"),
        ]);
        if is_mariadb {
            cmd.args(["-e", &format!("MARIADB_ROOT_PASSWORD={root_password}")]);
        }
        cmd.arg(image);
        cmd.args([
            "--ssl-ca=/etc/d2d-tls/ca.pem",
            "--ssl-cert=/etc/d2d-tls/server-cert.pem",
            "--ssl-key=/etc/d2d-tls/server-key.pem",
            "--character-set-server=utf8mb4",
            "--collation-server=utf8mb4_unicode_ci",
        ]);
        if is_mariadb {
            cmd.arg("--ssl=ON");
        }
        cmd.args(extra_args);

        let out = cmd.output().expect("docker run must execute");
        assert!(
            out.status.success(),
            "failed to start {image}: {}",
            String::from_utf8_lossy(&out.stderr)
        );

        let container = Self {
            name,
            port,
            tls,
            root_password,
            is_mariadb,
        };
        container.wait_ready().await;
        container
    }

    async fn root_conn(&self) -> Conn {
        static RUSTLS_PROVIDER: std::sync::Once = std::sync::Once::new();
        RUSTLS_PROVIDER.call_once(|| {
            let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        });
        let ssl = SslOpts::default()
            .with_root_certs(vec![self.tls.ca_pem.as_bytes().to_vec().into()])
            .with_disable_built_in_roots(true)
            .with_danger_tls_hostname_override(Some("db.example.com".to_owned()));
        let opts = OptsBuilder::default()
            .ip_or_hostname("127.0.0.1")
            .tcp_port(self.port)
            .user(Some("root"))
            .pass(Some(self.root_password.clone()))
            .prefer_socket(false)
            .ssl_opts(Some(ssl));
        Conn::new(opts).await.expect("connect root")
    }

    async fn wait_ready(&self) {
        let deadline = Instant::now() + Duration::from_secs(90);
        while Instant::now() < deadline {
            if let Ok(mut conn) = self.try_root_conn().await
                && conn.query_drop("SELECT 1").await.is_ok()
            {
                let _ = conn.disconnect().await;
                return;
            }
            tokio::time::sleep(Duration::from_millis(400)).await;
        }
        let logs = Command::new("docker")
            .args(["logs", &self.name])
            .output()
            .map(|o| {
                format!(
                    "{}{}",
                    String::from_utf8_lossy(&o.stdout),
                    String::from_utf8_lossy(&o.stderr)
                )
            })
            .unwrap_or_default();
        panic!(
            "container {} did not become ready in time:\n{logs}",
            self.name
        );
    }

    async fn try_root_conn(&self) -> mysql_async::Result<Conn> {
        let opts = OptsBuilder::default()
            .ip_or_hostname("127.0.0.1")
            .tcp_port(self.port)
            .user(Some("root"))
            .pass(Some(self.root_password.clone()))
            .prefer_socket(false)
            .ssl_opts(None::<SslOpts>);
        Conn::new(opts).await
    }

    async fn seed(&self) {
        let mut conn = self.root_conn().await;
        let statements = [
            "CREATE DATABASE analytics CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci",
            "CREATE DATABASE secondary_db CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci",
            "CREATE TABLE analytics.customers (
                id INT PRIMARY KEY,
                name VARCHAR(100) NOT NULL COMMENT 'Customer display name',
                country VARCHAR(8) NOT NULL
            ) ENGINE=InnoDB COMMENT='Customers table'",
            "CREATE TABLE analytics.orders (
                id INT PRIMARY KEY,
                customer_id INT NOT NULL,
                label VARCHAR(64) NOT NULL,
                amount BIGINT NOT NULL,
                created_at DATETIME NOT NULL,
                INDEX idx_orders_label (label),
                CONSTRAINT fk_orders_customer FOREIGN KEY (customer_id) REFERENCES analytics.customers(id)
            ) ENGINE=InnoDB COMMENT='Order records'",
            "CREATE VIEW analytics.order_summary AS
             SELECT o.id, c.name, o.label
             FROM analytics.orders o
             JOIN analytics.customers c ON c.id = o.customer_id",
            "CREATE TABLE analytics.special_types (
                id INT PRIMARY KEY,
                u64_val BIGINT UNSIGNED NOT NULL,
                dec_val DECIMAL(38, 10) NOT NULL,
                zero_date DATE NOT NULL,
                zero_dt DATETIME NOT NULL,
                ts_utc TIMESTAMP(3) NOT NULL,
                flt4 FLOAT NOT NULL,
                bit_val BIT(8) NOT NULL,
                bit64_val BIT(64) NOT NULL,
                json_val JSON NOT NULL,
                enum_val ENUM('pending', 'paid', 'shipped') NOT NULL,
                set_val SET('read', 'write', 'export') NOT NULL,
                year_val YEAR NOT NULL,
                time_over_24 TIME(3) NOT NULL,
                neg_time TIME NOT NULL,
                utf8_text VARCHAR(255) CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci NOT NULL,
                utf8_bin_text VARCHAR(255) CHARACTER SET utf8mb4 COLLATE utf8mb4_bin NOT NULL,
                bin_val VARBINARY(16) NOT NULL,
                blob_val BLOB NOT NULL
            ) ENGINE=InnoDB",
            "CREATE TABLE analytics.large_items (
                id INT PRIMARY KEY,
                payload VARCHAR(64) NOT NULL
            ) ENGINE=InnoDB",
            "CREATE TABLE secondary_db.regions (
                code VARCHAR(8) PRIMARY KEY,
                title VARCHAR(64) NOT NULL
            ) ENGINE=InnoDB",
            "INSERT INTO analytics.customers VALUES
                (1, 'Alice', 'US'),
                (2, 'Bình Nguyễn', 'VN')",
            "INSERT INTO analytics.orders VALUES
                (1, 1, 'ok', 1200, '2026-01-01 10:00:00'),
                (2, 2, 'ok', 2500, '2026-01-02 11:00:00'),
                (3, 1, 'vip', 9900, '2026-01-03 12:00:00'),
                (4, 2, 'ok', 4200, '2026-01-04 13:00:00'),
                (5, 1, 'ok', 1500, '2026-01-05 14:00:00')",
            "INSERT INTO secondary_db.regions VALUES ('VN', 'Việt Nam')",
        ];

        for sql in statements {
            conn.query_drop(sql)
                .await
                .unwrap_or_else(|e| panic!("seed failed on `{sql}`: {e}"));
        }

        // Allow zero dates during test seeding and set non-UTC global zone to prove sessions force UTC.
        conn.query_drop("SET GLOBAL time_zone = '+07:00'")
            .await
            .unwrap();
        conn.query_drop("SET SESSION time_zone = '+00:00'")
            .await
            .unwrap();
        conn.query_drop("SET SESSION sql_mode = ''").await.unwrap();
        conn.query_drop(
            "INSERT INTO analytics.special_types VALUES (
                1,
                18446744073709551615,
                1234567890123456789012345678.1234567890,
                '0000-00-00',
                '0000-00-00 00:00:00',
                '2026-01-31 06:05:00.500',
                0.1,
                b'10101010',
                b'1111111111111111111111111111111111111111111111111111111111111111',
                '{\"city\":\"Hà Nội\",\"tags\":[\"vip\",\"🚀\"]}',
                'paid',
                'read,export',
                2026,
                '123:45:06.789',
                '-48:15:30',
                'Phở bò Hà Nội 🍜🚀🎉',
                'Tiếng Việt 🇻🇳',
                UNHEX('00FF80FE0102'),
                UNHEX('DEADBEEFCAFE')
            )",
        )
        .await
        .unwrap();

        let mut values = Vec::new();
        for i in 1..=40 {
            values.push(format!("({i}, 'item-{i:03}')"));
        }
        conn.query_drop(format!(
            "INSERT INTO analytics.large_items VALUES {}",
            values.join(",")
        ))
        .await
        .unwrap();

        // Many pages of rows with only two sort values
        let ties: Vec<String> = (1..=2048)
            .map(|i| format!("({i}, 'group-{}')", i % 2))
            .collect();
        for sql in [
            "CREATE TABLE analytics.ties (id INT PRIMARY KEY, grp VARCHAR(8) NOT NULL)".to_owned(),
            format!("INSERT INTO analytics.ties VALUES {}", ties.join(",")),
        ] {
            conn.query_drop(sql).await.unwrap();
        }

        // Rows that a plain ORDER BY takes for equal although they differ
        let letter_case: Vec<String> = (0..11)
            .map(|bit| format!("IF((id - 1) & {}, 'A', 'a')", 1 << bit))
            .collect();
        let letter_case = format!("CONCAT({})", letter_case.join(","));
        for (table, definition, value) in [
            ("no_key", "n INT", "id"),
            ("long_text", "t LONGTEXT", "CONCAT(REPEAT('x', 2000), id)"),
            ("letter_case", "t VARCHAR(20)", &letter_case),
            ("float", "f FLOAT", "1 + id / 1048576e0"),
            ("json", "j JSON", "JSON_OBJECT('n', id)"),
            ("point", "p POINT", "POINT(id, 1)"),
            ("nulls", "a INT, b INT", "NULL, id"),
            (
                "long_key",
                "k VARCHAR(700) PRIMARY KEY",
                "CONCAT(REPEAT('x', 690), id)",
            ),
            (
                "unique_key",
                "a INT NOT NULL, b INT NOT NULL, UNIQUE (a, b)",
                "1, id",
            ),
        ] {
            for sql in [
                format!(
                    "CREATE TABLE analytics.ties_{table} (grp VARCHAR(8) NOT NULL, {definition})"
                ),
                format!(
                    "INSERT INTO analytics.ties_{table} SELECT grp, {value} FROM analytics.ties"
                ),
            ] {
                conn.query_drop(&sql)
                    .await
                    .unwrap_or_else(|e| panic!("seed failed on `{sql}`: {e}"));
            }
        }
        conn.query_drop("CREATE VIEW analytics.ties_view AS SELECT * FROM analytics.ties_no_key")
            .await
            .unwrap();

        if !self.is_mariadb {
            conn.query_drop(
                "CREATE TABLE analytics.functional_index (
                    id INT PRIMARY KEY,
                    name VARCHAR(20),
                    INDEX idx_lower_name ((LOWER(name)))
                )",
            )
            .await
            .unwrap();
        }

        // Read-only user, wildcard writer, role writer, and superuser
        for sql in [
            "CREATE USER 'd2d_ro'@'%' IDENTIFIED BY 'testpass1'",
            "GRANT SELECT ON analytics.* TO 'd2d_ro'@'%'",
            "GRANT SELECT ON secondary_db.* TO 'd2d_ro'@'%'",
            "CREATE USER 'd2d_wild'@'%' IDENTIFIED BY 'testpass2'",
            "GRANT SELECT, INSERT ON `analyt%`.* TO 'd2d_wild'@'%'",
            "CREATE ROLE 'writer_role'",
            "GRANT UPDATE ON analytics.* TO 'writer_role'",
            "CREATE USER 'd2d_role'@'%' IDENTIFIED BY 'testpass3'",
            "GRANT SELECT ON analytics.* TO 'd2d_role'@'%'",
            "GRANT 'writer_role' TO 'd2d_role'@'%'",
            "CREATE USER 'd2d_super'@'%' IDENTIFIED BY 'testpass4'",
            "GRANT ALL PRIVILEGES ON *.* TO 'd2d_super'@'%' WITH GRANT OPTION",
            "CREATE USER 'd2d_global_ro'@'%' IDENTIFIED BY 'testpass5'",
            "GRANT SELECT ON *.* TO 'd2d_global_ro'@'%'",
        ] {
            conn.query_drop(sql)
                .await
                .unwrap_or_else(|e| panic!("user setup failed on `{sql}`: {e}"));
        }

        conn.disconnect().await.unwrap();
    }
}

#[derive(Default)]
struct CaptureSink(Vec<DiscoveredTable>);

impl DiscoverSink for CaptureSink {
    fn push_table<'a>(
        &'a mut self,
        table: DiscoveredTable,
    ) -> BoxFuture<'a, Result<(), ConnectorError>> {
        Box::pin(async move {
            self.0.push(table);
            Ok(())
        })
    }
}

fn tls_config(c: &MysqlContainer, username: &str, database: Option<&str>) -> serde_json::Value {
    let mut obj = serde_json::Map::new();
    obj.insert("host".to_owned(), json!("127.0.0.1"));
    obj.insert("port".to_owned(), json!(c.port));
    obj.insert("username".to_owned(), json!(username));
    obj.insert("tls_mode".to_owned(), json!("require"));
    obj.insert("ca_cert".to_owned(), json!(c.tls.ca_pem));
    obj.insert("tls_server_name".to_owned(), json!("db.example.com"));
    if let Some(db) = database {
        obj.insert("database".to_owned(), json!(db));
    }
    serde_json::Value::Object(obj)
}

async fn verify_image(image: &str) {
    eprintln!("=== Starting MySQL/MariaDB integration suite on {image} ===");
    let c = MysqlContainer::start(image).await;
    c.seed().await;

    let connector = MysqlConnector::new();
    let ro_config = tls_config(&c, "d2d_ro", Some("analytics"));
    let ro_secrets = SecretMap::from_pairs([("password", "testpass1")]);

    // 1. Shared connector conformance suite (over TLS!)
    let fixture = ConformanceFixture {
        project_id: Uuid::now_v7(),
        project_dir: None,
        valid_config: ro_config.clone(),
        valid_secrets: ro_secrets.clone(),
        bad_credentials: Some(BadCredentials {
            secrets: SecretMap::from_pairs([("password", "badtestneedle")]),
            needle: "badtestneedle".to_owned(),
        }),
        expected_schema: String::new(),
        expected_table: TableRef {
            database_name: "analytics".to_owned(),
            schema_name: String::new(),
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
            schema_name: String::new(),
            name: "large_items".to_owned(),
        }),
        readonly_select_sql: "SELECT id, label FROM analytics.orders ORDER BY id".to_owned(),
        parameterized_sql: "SELECT id, label FROM analytics.orders WHERE label = ?".to_owned(),
        parameterized_params: vec![QueryParam::Text("ok".to_owned())],
        expected_parameterized_min_rows: 3,
        write_attempt_sql: "DELETE FROM analytics.orders WHERE id = 1".to_owned(),
        // Runs for minutes on any machine, so that a time limit or a cancel always comes first.
        slow_query_sql: "WITH RECURSIVE r AS (SELECT 1 AS n UNION ALL SELECT n + 1 FROM r WHERE n < 400) SELECT COUNT(*) FROM r a JOIN r b ON 1 = 1 JOIN r c ON 1 = 1 JOIN r d ON 1 = 1".to_owned(),
    };
    run_conformance_suite(&connector, &fixture).await;

    // 2. Verify discovery details: DatabaseTable hierarchy, views, comments, PKs, FKs, multi-DB
    let multi_db_config = tls_config(&c, "d2d_ro", None);
    let ctx_multi = ConnectorContext {
        project_id: Uuid::now_v7(),
        source_id: Some(Uuid::now_v7()),
        config: &multi_db_config,
        secrets: &ro_secrets,
        project_dir: None,
        cancel: CancellationToken::new(),
    };
    let mut sink = CaptureSink::default();
    let summary = connector.discover(&ctx_multi, &mut sink).await.unwrap();
    assert_eq!(summary.schema_count, 2, "analytics + secondary_db");
    assert!(
        summary.warnings.is_empty(),
        "ro user over TLS has no warnings"
    );

    let orders = sink
        .0
        .iter()
        .find(|t| t.database_name == "analytics" && t.name == "orders")
        .unwrap();
    assert_eq!(orders.schema_name, "");
    assert_eq!(orders.kind, TableKind::Table);
    assert_eq!(orders.comment.as_deref(), Some("Order records"));
    assert_eq!(orders.foreign_keys.len(), 1);
    assert_eq!(orders.foreign_keys[0].from_columns, vec!["customer_id"]);
    assert_eq!(orders.foreign_keys[0].to_database, "analytics");
    assert_eq!(orders.foreign_keys[0].to_schema, "");
    assert_eq!(orders.foreign_keys[0].to_table, "customers");
    assert_eq!(orders.foreign_keys[0].to_columns, vec!["id"]);

    let view = sink
        .0
        .iter()
        .find(|t| t.database_name == "analytics" && t.name == "order_summary")
        .unwrap();
    assert_eq!(view.kind, TableKind::View);

    let special_table = sink
        .0
        .iter()
        .find(|t| t.database_name == "analytics" && t.name == "special_types")
        .unwrap();
    let col_map: std::collections::HashMap<_, _> = special_table
        .columns
        .iter()
        .map(|col| (col.name.as_str(), col.canonical_type))
        .collect();
    assert_eq!(col_map["u64_val"], CanonicalType::Uint64);
    assert_eq!(col_map["dec_val"], CanonicalType::Decimal);
    assert_eq!(col_map["zero_date"], CanonicalType::Date);
    assert_eq!(col_map["zero_dt"], CanonicalType::Timestamp);
    assert_eq!(col_map["bit_val"], CanonicalType::Uint64);
    assert_eq!(col_map["json_val"], CanonicalType::Json);
    assert_eq!(col_map["enum_val"], CanonicalType::Text);
    assert_eq!(col_map["set_val"], CanonicalType::Text);
    assert_eq!(col_map["year_val"], CanonicalType::Int64);
    assert_eq!(col_map["time_over_24"], CanonicalType::Time);
    assert_eq!(col_map["utf8_text"], CanonicalType::Text);
    assert_eq!(col_map["utf8_bin_text"], CanonicalType::Text);
    assert_eq!(col_map["bin_val"], CanonicalType::Binary);
    assert_eq!(col_map["blob_val"], CanonicalType::Binary);

    // 3. Verify all 11 special types via query & preview_page
    let ctx_ro = ConnectorContext {
        project_id: Uuid::now_v7(),
        source_id: Some(Uuid::now_v7()),
        config: &ro_config,
        secrets: &ro_secrets,
        project_dir: None,
        cancel: CancellationToken::new(),
    };
    let mut q_sink = CollectSink::new(ResultLimits::default());
    connector
        .query(
            &ctx_ro,
            &QueryRequest::raw("SELECT u64_val, dec_val, zero_date, zero_dt, ts_utc, flt4, bit_val, bit64_val, json_val, enum_val, set_val, year_val, time_over_24, neg_time, utf8_text, utf8_bin_text, bin_val, blob_val FROM analytics.special_types".to_owned(), Vec::new(), DEFAULT_QUERY_TIMEOUT),
            &mut q_sink,
        )
        .await
        .unwrap();
    assert_eq!(q_sink.row_count(), 1);
    let cols = &q_sink.columns;
    let row = q_sink.row_json_values(0);
    assert_eq!(cols[0].canonical_type, CanonicalType::Uint64);
    assert_eq!(row[0], json!("18446744073709551615"));

    assert_eq!(cols[1].canonical_type, CanonicalType::Decimal);
    assert_eq!(cols[1].precision, Some(38));
    assert_eq!(cols[1].scale, Some(10));
    assert_eq!(row[1], json!("1234567890123456789012345678.1234567890"));

    assert_eq!(cols[2].canonical_type, CanonicalType::Date);
    assert_eq!(row[2], json!("0000-00-00"));

    assert_eq!(cols[3].canonical_type, CanonicalType::Timestamp);
    assert_eq!(row[3], json!("0000-00-00T00:00:00"));

    assert_eq!(cols[4].canonical_type, CanonicalType::TimestampTz);
    assert_eq!(row[4], json!("2026-01-31T06:05:00.5Z"));

    assert_eq!(cols[5].canonical_type, CanonicalType::Float64);
    assert_eq!(row[5], json!(0.1));

    assert_eq!(cols[6].canonical_type, CanonicalType::Uint64);
    assert_eq!(row[6], json!("170"));
    assert_eq!(row[7], json!("18446744073709551615"));

    let is_mariadb = image.contains("mariadb");
    assert_eq!(
        cols[8].canonical_type,
        if is_mariadb {
            CanonicalType::Text
        } else {
            CanonicalType::Json
        }
    );
    let raw_json = row[8].as_str().expect("json cell must be a JSON string");
    assert_eq!(
        serde_json::from_str::<Value>(raw_json).unwrap(),
        json!({ "city": "Hà Nội", "tags": ["vip", "🚀"] })
    );
    assert_eq!(row[9], json!("paid"));
    assert_eq!(row[10], json!("read,export"));
    assert_eq!(row[11], json!("2026"));
    assert_eq!(row[12], json!("123:45:06.789"));
    assert_eq!(row[13], json!("-48:15:30"));
    assert_eq!(row[14], json!("Phở bò Hà Nội 🍜🚀🎉"));
    assert_eq!(cols[15].canonical_type, CanonicalType::Text);
    assert_eq!(row[15], json!("Tiếng Việt 🇻🇳"));
    assert_eq!(cols[16].canonical_type, CanonicalType::Binary);
    assert_eq!(row[16], json!("AP+A/gEC"));
    assert_eq!(cols[17].canonical_type, CanonicalType::Binary);
    assert_eq!(row[17], json!("3q2+78r+"));

    let preview = connector
        .preview_page(
            &ctx_ro,
            &PreviewRequest {
                table: TableRef {
                    database_name: "analytics".to_owned(),
                    schema_name: String::new(),
                    name: "special_types".to_owned(),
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
    assert_eq!(preview_row[1], json!("18446744073709551615"));
    assert_eq!(preview_row[4], json!("0000-00-00T00:00:00"));
    assert_eq!(preview_row[5], json!("2026-01-31T06:05:00.5Z"));
    assert_eq!(preview_row[6], json!(0.1));
    assert_eq!(preview_row[13], json!("123:45:06.789"));

    // 4. Verify TLS verification fails on wrong CA and wrong hostname (no silent fallback)
    let mut wrong_ca_cfg = ro_config.clone();
    wrong_ca_cfg["ca_cert"] = json!(c.tls.wrong_ca_pem);
    let err_ca = connector
        .test_connection(&ConnectorContext {
            project_id: ctx_ro.project_id,
            source_id: ctx_ro.source_id,
            config: &wrong_ca_cfg,
            secrets: &ro_secrets,
            project_dir: None,
            cancel: CancellationToken::new(),
        })
        .await
        .unwrap_err();
    assert_eq!(err_ca.code, ConnectorErrorCode::TlsError);

    let mut wrong_host_cfg = ro_config.clone();
    wrong_host_cfg["tls_server_name"] = json!("wrong-host.example.com");
    let err_host = connector
        .test_connection(&ConnectorContext {
            project_id: ctx_ro.project_id,
            source_id: ctx_ro.source_id,
            config: &wrong_host_cfg,
            secrets: &ro_secrets,
            project_dir: None,
            cancel: CancellationToken::new(),
        })
        .await
        .unwrap_err();
    assert_eq!(err_host.code, ConnectorErrorCode::TlsError);

    // Local host explicit tls_mode=disable succeeds with TlsDisabled warning
    let local_plain = json!({
        "host": "127.0.0.1",
        "port": c.port,
        "database": "analytics",
        "username": "d2d_ro",
        "tls_mode": "disable"
    });
    let plain_ans = connector
        .test_connection(&ConnectorContext {
            project_id: ctx_ro.project_id,
            source_id: ctx_ro.source_id,
            config: &local_plain,
            secrets: &ro_secrets,
            project_dir: None,
            cancel: CancellationToken::new(),
        })
        .await
        .unwrap();
    assert!(plain_ans.ok);
    assert!(
        plain_ans
            .warnings
            .iter()
            .any(|w| w.code == WarningCode::TlsDisabled)
    );

    // 5. Verify warnings for write rights through wildcard grants, roles, and superuser
    let wild_cfg = tls_config(&c, "d2d_wild", Some("analytics"));
    let wild_secrets = SecretMap::from_pairs([("password", "testpass2")]);
    let wild_ans = connector
        .test_connection(&ConnectorContext {
            project_id: ctx_ro.project_id,
            source_id: ctx_ro.source_id,
            config: &wild_cfg,
            secrets: &wild_secrets,
            project_dir: None,
            cancel: CancellationToken::new(),
        })
        .await
        .unwrap();
    assert!(
        wild_ans
            .warnings
            .iter()
            .any(|w| w.code == WarningCode::WriteRights),
        "wildcard grant must warn: {wild_ans:?}"
    );

    let role_cfg = tls_config(&c, "d2d_role", Some("analytics"));
    let role_secrets = SecretMap::from_pairs([("password", "testpass3")]);
    let role_ans = connector
        .test_connection(&ConnectorContext {
            project_id: ctx_ro.project_id,
            source_id: ctx_ro.source_id,
            config: &role_cfg,
            secrets: &role_secrets,
            project_dir: None,
            cancel: CancellationToken::new(),
        })
        .await
        .unwrap();
    assert!(
        role_ans
            .warnings
            .iter()
            .any(|w| w.code == WarningCode::WriteRights),
        "role grant (even inactive by default) must warn: {role_ans:?}"
    );

    let super_cfg = tls_config(&c, "d2d_super", Some("analytics"));
    let super_secrets = SecretMap::from_pairs([("password", "testpass4")]);
    let super_ans = connector
        .test_connection(&ConnectorContext {
            project_id: ctx_ro.project_id,
            source_id: ctx_ro.source_id,
            config: &super_cfg,
            secrets: &super_secrets,
            project_dir: None,
            cancel: CancellationToken::new(),
        })
        .await
        .unwrap();
    let super_codes: Vec<_> = super_ans.warnings.iter().map(|w| w.code.clone()).collect();
    assert!(super_codes.contains(&WarningCode::Superuser));
    assert!(super_codes.contains(&WarningCode::WriteRights));

    // 6. Verify read-only session & transaction even with sqlguard off (using d2d_super!)
    let super_parsed = MysqlConfig::parse(&super_cfg).unwrap();
    let (mut ro_session, _) = open_readonly_session(
        super_parsed.build_opts("testpass4").unwrap(),
        Duration::from_secs(10),
        &CancellationToken::new(),
    )
    .await
    .unwrap();
    ro_session
        .query_drop("START TRANSACTION READ ONLY")
        .await
        .unwrap();
    let write_err = ro_session
        .query_drop("INSERT INTO analytics.customers VALUES (99, 'Hack', 'XX')")
        .await
        .unwrap_err();
    match write_err {
        mysql_async::Error::Server(s) => {
            assert!(matches!(s.code, 1792 | 1290), "unexpected code: {s:?}")
        }
        other => panic!("expected server RO error, got {other:?}"),
    }
    let _ = ro_session.disconnect().await;

    // 7. Verify execution time limit (max_execution_time on MySQL, max_statement_time on MariaDB)
    let mut to_sink = CollectSink::new(ResultLimits::default());
    let timeout_err = connector
        .query(
            &ctx_ro,
            &QueryRequest::raw(
                fixture.slow_query_sql.clone(),
                Vec::new(),
                Duration::from_millis(200),
            ),
            &mut to_sink,
        )
        .await
        .expect_err("slow query must hit timeout");
    assert_eq!(timeout_err.code, ConnectorErrorCode::QueryTimeout);

    // 8. Verify KILL QUERY stops ONLY the cancelled query and leaves other queries untouched
    let cancel_one = CancellationToken::new();
    let cancel_trigger = cancel_one.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        cancel_trigger.cancel();
    });

    let ctx_cancelled = ConnectorContext {
        project_id: Uuid::now_v7(),
        source_id: Some(Uuid::now_v7()),
        config: &ro_config,
        secrets: &ro_secrets,
        project_dir: None,
        cancel: cancel_one,
    };
    let mut c_sink = CollectSink::new(ResultLimits::default());
    let mut ok_sink = CollectSink::new(ResultLimits::default());

    let req_cancel = QueryRequest::raw(
        fixture.slow_query_sql.clone(),
        Vec::new(),
        DEFAULT_QUERY_TIMEOUT,
    );
    let req_ok = QueryRequest::raw(
        "SELECT COUNT(*) FROM analytics.orders".to_owned(),
        Vec::new(),
        DEFAULT_QUERY_TIMEOUT,
    );

    let (res_cancel, res_ok) = tokio::join!(
        connector.query(&ctx_cancelled, &req_cancel, &mut c_sink),
        connector.query(&ctx_ro, &req_ok, &mut ok_sink)
    );
    assert_eq!(res_cancel.unwrap_err().code, ConnectorErrorCode::Cancelled);
    res_ok.unwrap();
    assert_eq!(ok_sink.row_count(), 1);
    assert_eq!(ok_sink.row_json_values(0)[0], json!("5"));

    // Confirm no stray long query remains running on the server
    let mut admin = c.root_conn().await;
    let running: Vec<String> = admin
        .query("SELECT INFO FROM information_schema.PROCESSLIST WHERE USER = 'd2d_ro' AND INFO LIKE '%RECURSIVE%'")
        .await
        .unwrap();
    assert!(
        running.is_empty(),
        "cancelled query still running: {running:?}"
    );
    let _ = admin.disconnect().await;

    verify_functional_index(&c, &sink.0);
    verify_sorted_preview_has_no_repeats(&connector, &ctx_ro).await;
    verify_keyset_pages(&connector, &ctx_ro, &c).await;
    verify_errors_hide_row_values(&connector, &ctx_ro, c.is_mariadb).await;
    verify_timeout_setting_limits_queries(
        &connector,
        &ctx_ro,
        &fixture.slow_query_sql,
        c.is_mariadb,
    )
    .await;
    verify_global_select_has_no_warning(&connector, &c).await;
    if c.is_mariadb && !image.contains("10.6") {
        verify_public_grant_warns(&connector, &c).await;
    }
    verify_server_sql_mode_does_not_change_the_syntax(&connector, &c, &ctx_ro).await;

    // 9. Run the full runner feature over the protocol Peer (HPKE sealed secret -> TestSource -> DiscoverSource)
    verify_runner_protocol_end_to_end(&ro_config, "testpass1").await;
}

fn verify_functional_index(c: &MysqlContainer, tables: &[DiscoveredTable]) {
    if c.is_mariadb {
        return;
    }
    let table = tables
        .iter()
        .find(|t| t.name == "functional_index")
        .unwrap();
    assert_eq!(table.columns.len(), 2);
    assert!(!table.columns[1].is_indexed, "only the expression has one");
}

async fn verify_sorted_preview_has_no_repeats(
    connector: &MysqlConnector,
    ctx: &ConnectorContext<'_>,
) {
    let mut broken = Vec::new();
    for table in [
        "ties",
        "ties_no_key",
        "ties_view",
        "ties_long_text",
        "ties_letter_case",
        "ties_float",
        "ties_json",
        "ties_point",
        "ties_nulls",
        "ties_long_key",
        "ties_unique_key",
    ] {
        for direction in [SortDirection::Asc, SortDirection::Desc] {
            let mut request = PreviewRequest {
                table: TableRef {
                    database_name: "analytics".to_owned(),
                    schema_name: String::new(),
                    name: table.to_owned(),
                },
                page_size: 100,
                cursor: None,
                sort: vec![SortSpec {
                    column: "grp".to_owned(),
                    direction,
                }],
            };
            let mut rows = 0;
            let mut distinct = HashSet::new();
            loop {
                let page = connector.preview_page(ctx, &request).await.unwrap();
                rows += page.rows.len();
                distinct.extend(page.rows.iter().map(|row| format!("{row:?}")));
                request.cursor = page.next_cursor;
                if request.cursor.is_none() {
                    break;
                }
            }
            if (rows, distinct.len()) != (2048, 2048) {
                broken.push(format!(
                    "{table} {direction:?}: {rows} rows, {} distinct",
                    distinct.len()
                ));
            }
        }
    }
    assert!(
        broken.is_empty(),
        "pages repeat or skip rows with equal sort values: {broken:#?}"
    );
}

async fn run_query(
    connector: &MysqlConnector,
    ctx: &ConnectorContext<'_>,
    sql: &str,
) -> Result<Vec<Vec<Value>>, ConnectorError> {
    let mut sink = CollectSink::new(ResultLimits::default());
    let request = QueryRequest::raw(sql.to_owned(), Vec::new(), DEFAULT_QUERY_TIMEOUT);
    connector.query(ctx, &request, &mut sink).await?;
    Ok(sink.all_json_rows())
}

/// Pages by key give the rows of one ordered query, without a gap or a repeat.
async fn verify_keyset_pages(
    connector: &MysqlConnector,
    ctx: &ConnectorContext<'_>,
    c: &MysqlContainer,
) {
    let mut admin = c.root_conn().await;
    for statement in [
        "CREATE TABLE analytics.paged (
            id VARCHAR(8) NOT NULL, a VARCHAR(32) COLLATE utf8mb4_bin NOT NULL, b INT NOT NULL,
            note VARCHAR(16), at DATETIME(6) NOT NULL, amount DECIMAL(38,10) NOT NULL,
            big BIGINT UNSIGNED NOT NULL, body LONGTEXT NOT NULL,
            PRIMARY KEY (a, b), INDEX (note), INDEX (at), INDEX (amount), INDEX (big)
        )",
        "INSERT INTO analytics.paged
         WITH RECURSIVE r(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM r WHERE n < 200)
         SELECT n, CONCAT('k''; -- ', n % 7), n, IF(n % 3 = 0, NULL, CONCAT('v', n % 11)),
                TIMESTAMPADD(MICROSECOND, n % 9, '2026-01-01'), (n % 5) / 3,
                18446744073709551000 + n % 4, REPEAT('é', 100000)
         FROM r",
    ] {
        admin.query_drop(statement).await.unwrap();
    }

    let mut orders = vec![(None, "a, b".to_owned())];
    for column in ["note", "at", "amount", "big"] {
        for (direction, way) in [(SortDirection::Asc, "ASC"), (SortDirection::Desc, "DESC")] {
            orders.push((
                Some(SortSpec {
                    column: column.to_owned(),
                    direction,
                }),
                format!("{column} {way}, a {way}, b {way}"),
            ));
        }
    }
    let mut request = PreviewRequest {
        table: TableRef {
            database_name: "analytics".to_owned(),
            schema_name: String::new(),
            name: "paged".to_owned(),
        },
        page_size: 7,
        cursor: None,
        sort: Vec::new(),
    };
    for (sort, order) in orders {
        request.sort = sort.into_iter().collect();
        request.cursor = None;
        let mut ids = Vec::new();
        loop {
            let page = connector.browse_page(ctx, &request).await.unwrap();
            for row in json_rows(&page.rows) {
                ids.push(row[0].as_str().unwrap().to_owned());
                let sent = row[7].to_string().len();
                assert!((4_096..50_000).contains(&sent), "{sent}");
            }
            assert!(ids.len() <= 1_000, "the pages do not end");
            match page.next_cursor {
                None => break,
                Some(cursor @ PageCursor::Keyset(_)) => request.cursor = Some(cursor),
                Some(cursor) => panic!("not paged by the key: {cursor:?}"),
            }
        }
        let expected: Vec<String> = admin
            .query(format!("SELECT id FROM analytics.paged ORDER BY {order}"))
            .await
            .unwrap();
        assert_eq!(ids, expected, "{order}");
    }

    request.sort = Vec::new();
    for forged in [
        "1 OR 1=1",
        r#"{"order":[["a",false]],"values":[{"text":"x"}]}"#,
    ] {
        request.cursor = Some(PageCursor::Keyset(forged.to_owned()));
        let error = connector.preview_page(ctx, &request).await.unwrap_err();
        assert_eq!(error.code, ConnectorErrorCode::InvalidConfig, "{forged}");
    }
    // The bytes are "z'); DROP TABLE analytics.paged; --".
    let injected = r#"{"order":[["a",false],["b",false]],"values":[{"bytes":"eicpOyBEUk9QIFRBQkxFIGFuYWx5dGljcy5wYWdlZDsgLS0="},{"int":1}]}"#;
    request.cursor = Some(PageCursor::Keyset(injected.to_owned()));
    let page = connector.preview_page(ctx, &request).await.unwrap();
    assert!(page.rows.is_empty());
    admin
        .query_drop("DROP TABLE analytics.paged")
        .await
        .unwrap();
    let _ = admin.disconnect().await;
}

async fn verify_errors_hide_row_values(
    connector: &MysqlConnector,
    ctx: &ConnectorContext<'_>,
    is_mariadb: bool,
) {
    // The guard refuses this function, so the query goes straight to the server.
    let opts = MysqlConfig::parse(ctx.config)
        .unwrap()
        .build_opts(ctx.secrets.get("password").unwrap())
        .unwrap();
    let (mut session, _) = open_readonly_session(opts, Duration::from_secs(10), &ctx.cancel)
        .await
        .unwrap();
    let raw = session
        .query_drop(
            "SELECT EXTRACTVALUE(1, CONCAT('~',
                (SELECT payload FROM analytics.large_items WHERE id = 1)))",
        )
        .await
        .unwrap_err();
    assert!(raw.to_string().contains("item-"), "{raw}");
    let mut errors = vec![(map_driver_error(raw, false), "1105")];
    session.disconnect().await.unwrap();

    if is_mariadb {
        let duplicate = "SELECT COUNT(*), CONCAT(a.payload, FLOOR(RAND(0) * 2)) x
            FROM analytics.large_items a JOIN analytics.large_items b ON 1 = 1 GROUP BY x";
        let err = run_query(connector, ctx, duplicate).await.unwrap_err();
        errors.push((err, "1062"));
    }
    for (err, number) in errors {
        assert_eq!(err.code, ConnectorErrorCode::Internal, "{err:?}");
        assert!(err.message.contains(number), "{err:?}");
        assert!(!err.message.contains("item-"), "{err:?}");
    }

    // Value/conversion errors return ValueError without quoting row values in errors or logs.
    let val_sql = if is_mariadb {
        "SELECT 9223372036854775807 + id, 'SECRET-VALUE-123' FROM analytics.large_items"
    } else {
        "SELECT CAST(CONCAT(payload, 'SECRET-VALUE-123') AS JSON) FROM analytics.large_items"
    };
    assert_query_error_never_leaks_row_value(
        connector,
        ctx,
        val_sql,
        ConnectorErrorCode::ValueError,
        "SECRET-VALUE-123",
    )
    .await;
}

async fn verify_timeout_setting_limits_queries(
    connector: &MysqlConnector,
    ctx: &ConnectorContext<'_>,
    slow_sql: &str,
    is_mariadb: bool,
) {
    let mut config = ctx.config.clone();
    config["query_timeout_secs"] = json!(1);
    let ctx = ConnectorContext {
        project_id: ctx.project_id,
        source_id: ctx.source_id,
        config: &config,
        secrets: ctx.secrets,
        project_dir: None,
        cancel: CancellationToken::new(),
    };
    let started = Instant::now();
    let mut sink = CollectSink::new(ResultLimits::default());
    let err = connector
        .query(
            &ctx,
            &QueryRequest::raw(slow_sql.to_owned(), Vec::new(), Duration::from_secs(1)),
            &mut sink,
        )
        .await
        .unwrap_err();
    assert_eq!(err.code, ConnectorErrorCode::QueryTimeout);
    assert!(started.elapsed() < Duration::from_secs(15));

    // Session setup configures DB execution limit to the supplied run timeout (90s).
    let opts = MysqlConfig::parse(&config)
        .unwrap()
        .build_opts(ctx.secrets.get("password").unwrap())
        .unwrap();
    let (mut session, _) = open_readonly_session(opts, Duration::from_secs(90), &ctx.cancel)
        .await
        .unwrap();
    let var_sql = if is_mariadb {
        "SELECT CAST(@@SESSION.max_statement_time AS SIGNED)"
    } else {
        "SELECT CAST(@@SESSION.max_execution_time AS SIGNED)"
    };
    let val: Option<i64> = session.query_first(var_sql).await.unwrap();
    let _ = session.disconnect().await;
    assert_eq!(val, Some(if is_mariadb { 90 } else { 90_000 }));
}

async fn warning_codes(
    connector: &MysqlConnector,
    config: &Value,
    password: &str,
) -> Vec<WarningCode> {
    let secrets = SecretMap::from_pairs([("password", password)]);
    let answer = connector
        .test_connection(&ConnectorContext {
            project_id: Uuid::now_v7(),
            source_id: None,
            config,
            secrets: &secrets,
            project_dir: None,
            cancel: CancellationToken::new(),
        })
        .await
        .unwrap();
    answer.warnings.into_iter().map(|w| w.code).collect()
}

async fn verify_global_select_has_no_warning(connector: &MysqlConnector, c: &MysqlContainer) {
    for database in [Some("analytics"), None] {
        let config = tls_config(c, "d2d_global_ro", database);
        assert_eq!(warning_codes(connector, &config, "testpass5").await, []);
    }
}

async fn verify_public_grant_warns(connector: &MysqlConnector, c: &MysqlContainer) {
    let config = tls_config(c, "d2d_ro", Some("analytics"));
    let mut root = c.root_conn().await;
    root.query_drop("GRANT INSERT ON analytics.* TO PUBLIC")
        .await
        .unwrap();
    assert_eq!(
        warning_codes(connector, &config, "testpass1").await,
        [WarningCode::WriteRights]
    );
    root.query_drop("REVOKE INSERT ON analytics.* FROM PUBLIC")
        .await
        .unwrap();
    assert_eq!(warning_codes(connector, &config, "testpass1").await, []);
    root.disconnect().await.unwrap();
}

async fn verify_server_sql_mode_does_not_change_the_syntax(
    connector: &MysqlConnector,
    c: &MysqlContainer,
    ctx: &ConnectorContext<'_>,
) {
    let mut root = c.root_conn().await;
    let original: String = root
        .query_first("SELECT @@GLOBAL.sql_mode")
        .await
        .unwrap()
        .unwrap();
    root.query_drop("SET GLOBAL sql_mode = 'ANSI_QUOTES,NO_BACKSLASH_ESCAPES'")
        .await
        .unwrap();
    let rows = run_query(
        connector,
        ctx,
        r#"SELECT "name", 'a\nb' FROM analytics.customers WHERE id = 1"#,
    )
    .await
    .unwrap();
    assert_eq!(rows, [[json!("name"), json!("a\nb")]]);
    root.exec_drop("SET GLOBAL sql_mode = ?", (original,))
        .await
        .unwrap();
    root.disconnect().await.unwrap();
}

async fn verify_runner_protocol_end_to_end(config: &Value, password: &str) {
    let dir = TempDir::new("runner-e2e");
    let layout = DataLayout::init(dir.path(), None).unwrap();
    let identity = Arc::new(
        IdentityFiles::open(layout.root())
            .unwrap()
            .identity()
            .unwrap(),
    );
    let secrets = Arc::new(SecretStore::open(&layout.secrets_dir()).unwrap());
    let projects = Arc::new(ProjectRegistry::open(&layout, None).unwrap());
    let mut registry = ConnectorRegistry::new();
    registry.register(Arc::new(MysqlConnector::new()));
    let files = Files::for_tests(&layout, &projects);

    let handlers = Arc::new(features::handlers(FeatureContext {
        identity: identity.clone(),
        source_secrets: Arc::new(SourceSecrets::new(secrets)),
        projects,
        connectors: Arc::new(registry),
        files,
        // No AI program: this test is about data sources.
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

    let (peer, client_conn) = Peer::new(
        t_a,
        1,
        Arc::new(data2dash_protocol::Handlers::new()),
        Timing::default(),
    );
    let (_server_peer, server_conn) = Peer::new(t_b, 1, handlers, Timing::default());
    tokio::spawn(client_conn.run());
    tokio::spawn(server_conn.run());

    let descriptors = peer
        .call(ListConnectors {}, Duration::from_secs(5))
        .await
        .unwrap()
        .answer()
        .await
        .unwrap();
    let mysql_desc = descriptors.iter().find(|d| d.kind == "mysql").unwrap();

    let project_id = Uuid::now_v7();
    let source_id = Uuid::now_v7();
    let destination: Map<String, Value> = mysql_desc
        .fields
        .iter()
        .filter(|f| f.destination)
        .filter_map(|f| Some((f.key.clone(), config.get(&f.key)?.clone())))
        .collect();
    let content = json!({
        "secrets": { "password": password },
        "destination": destination,
    });
    let pk =
        <X25519HkdfSha256 as hpke::Kem>::PublicKey::from_bytes(&identity.public().sealing_key.0)
            .unwrap();
    let aad = secret_aad(identity.public(), project_id, "mysql");
    let (enc, ct) = single_shot_seal::<AesGcm256, HkdfSha256, X25519HkdfSha256>(
        &OpModeS::Base,
        &pk,
        data2dash_protocol::sources::HPKE_INFO,
        content.to_string().as_bytes(),
        &aad,
    )
    .unwrap();
    let sealed = SealedSecret {
        version: 1,
        enc: Base64(enc.to_bytes().into()),
        ciphertext: BASE64_STANDARD.encode(ct),
    };

    peer.call(
        PutSourceSecret {
            idempotency_key: Uuid::now_v7(),
            project_id,
            source_id,
            kind: "mysql".to_owned(),
            config: config.clone(),
            sealed_secret: sealed,
        },
        Duration::from_secs(10),
    )
    .await
    .unwrap()
    .answer()
    .await
    .unwrap();

    let test_ans = peer
        .call(
            TestSource {
                project_id,
                source_id: Some(source_id),
                kind: "mysql".to_owned(),
                config: config.clone(),
                sealed_secret: None,
            },
            Duration::from_secs(15),
        )
        .await
        .unwrap()
        .answer()
        .await
        .unwrap();
    assert!(test_ans.ok, "{test_ans:?}");

    // Tampering with a destination field (database) must be refused by secret binding
    let mut tampered = config.clone();
    tampered["database"] = json!("secondary_db");
    let tampered_err = peer
        .call(
            TestSource {
                project_id,
                source_id: Some(source_id),
                kind: "mysql".to_owned(),
                config: tampered,
                sealed_secret: None,
            },
            Duration::from_secs(5),
        )
        .await
        .unwrap()
        .answer()
        .await
        .unwrap_err();
    assert!(matches!(
        tampered_err,
        CallError::Failed(Failure { ref code, .. }) if code == "source_secret_required"
    ));

    let call = peer
        .call(
            DiscoverSource {
                project_id,
                source_id,
                kind: "mysql".to_owned(),
                config: config.clone(),
            },
            Duration::from_secs(30),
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
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(tables.len(), summary.table_count as usize);
    assert!(tables.iter().any(|t| t.name == "orders"));
}

#[tokio::test]
#[ignore = "requires Docker daemon (MySQL 8.0, 9.7 and MariaDB 10.6, 12.3)"]
async fn mysql_and_mariadb_connector_suite_across_versions() {
    let images_env = std::env::var("D2D_MYSQL_TEST_IMAGES").ok();
    let images: Vec<&str> = match images_env.as_deref() {
        Some(raw) if !raw.trim().is_empty() => raw.split(',').map(str::trim).collect(),
        _ => vec!["mysql:8.0", "mysql:9.7", "mariadb:10.6", "mariadb:12.3"],
    };

    for image in images {
        verify_image(image).await;
    }
}

#[tokio::test]
#[ignore = "requires Docker daemon (MySQL 9.7)"]
async fn a_60_mb_row_is_refused() {
    let start_kb: u64 = fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("VmHWM:"))
                .and_then(|l| l.split_whitespace().nth(1))
                .and_then(|v| v.parse().ok())
        })
        .unwrap_or(0);
    let c = MysqlContainer::start_with_args("mysql:9.7", &["--max-allowed-packet=134217728"]).await;
    c.seed().await;
    let config = tls_config(&c, "d2d_ro", Some("analytics"));
    let secrets = SecretMap::from_pairs([("password", "testpass1")]);
    let ctx = ConnectorContext {
        project_id: Uuid::now_v7(),
        source_id: None,
        config: &config,
        secrets: &secrets,
        project_dir: None,
        cancel: CancellationToken::new(),
    };
    let connector = MysqlConnector::new();
    let mut sink = CollectSink::new(ResultLimits::default());
    let err = connector
        .query(
            &ctx,
            &QueryRequest::raw(
                "SELECT REPEAT('x', 60000000)".to_owned(),
                Vec::new(),
                DEFAULT_QUERY_TIMEOUT,
            ),
            &mut sink,
        )
        .await
        .unwrap_err();
    assert_eq!(err.code, ConnectorErrorCode::RowTooLarge, "{err:?}");
    let peak_kb: u64 = fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("VmHWM:"))
                .and_then(|l| l.split_whitespace().nth(1))
                .and_then(|v| v.parse().ok())
        })
        .unwrap_or(0);
    let delta_kib = peak_kb.saturating_sub(start_kb);
    println!(
        "mysql_60mb: start={:.1}MiB peak={:.1}MiB delta={:.1}MiB",
        start_kb as f64 / 1024.0,
        peak_kb as f64 / 1024.0,
        delta_kib as f64 / 1024.0
    );
    assert!(delta_kib < 100 * 1024, "delta too high: {delta_kib} KiB");
}

async fn wait_mysql_process(root: &mut Conn, pat: &str) -> bool {
    for _ in 0..100 {
        let ids: Vec<u64> = root
            .exec(
                "SELECT ID FROM information_schema.PROCESSLIST WHERE ID != CONNECTION_ID() AND INFO LIKE ?",
                (pat,),
            )
            .await
            .unwrap();
        if !ids.is_empty() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    false
}

async fn wait_mysql_gone(
    root: &mut Conn,
    pat: &str,
    started: Instant,
    limit: Duration,
) -> Option<Duration> {
    while started.elapsed() < limit {
        let ids: Vec<u64> = root
            .exec(
                "SELECT ID FROM information_schema.PROCESSLIST WHERE ID != CONNECTION_ID() AND INFO LIKE ?",
                (pat,),
            )
            .await
            .unwrap();
        if ids.is_empty() {
            let elapsed = started.elapsed();
            return (elapsed < limit).then_some(elapsed);
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    None
}

#[tokio::test]
#[ignore = "requires Docker daemon (MySQL 9.7 and MariaDB 12.3)"]
async fn cancel_leaves_no_process() {
    let images_env = std::env::var("D2D_MYSQL_TEST_IMAGES").ok();
    let images: Vec<&str> = match images_env.as_deref() {
        Some(raw) if !raw.trim().is_empty() => raw.split(',').map(str::trim).collect(),
        _ => vec!["mysql:9.7", "mariadb:12.3"],
    };

    for image in images {
        let c = MysqlContainer::start(image).await;
        c.seed().await;
        let config = tls_config(&c, "d2d_ro", Some("analytics"));
        let secrets = SecretMap::from_pairs([("password", "testpass1")]);
        let connector = MysqlConnector::new();
        let mut root = c.root_conn().await;

        // 1. Explicit cancel leaves no process in information_schema.processlist.
        let marker_cancel = "d2d_mysql_cancel_proc";
        let pat_cancel = format!("%{marker_cancel}%");
        let cancel = CancellationToken::new();
        let cancel_trigger = cancel.clone();
        let ctx_cancel = ConnectorContext {
            project_id: Uuid::now_v7(),
            source_id: None,
            config: &config,
            secrets: &secrets,
            project_dir: None,
            cancel,
        };
        let req_cancel = QueryRequest::raw(
            format!(
                "WITH RECURSIVE d(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM d WHERE n < 10) SELECT COUNT(*), '{marker_cancel}' FROM d a, d b, d c, d d1, d e, d f, d g, d h, d i"
            ),
            Vec::new(),
            DEFAULT_QUERY_TIMEOUT,
        );
        let mut sink_cancel = CollectSink::new(ResultLimits::default());
        let q_fut = connector.query(&ctx_cancel, &req_cancel, &mut sink_cancel);
        let mon_fut = async {
            assert!(
                wait_mysql_process(&mut root, &pat_cancel).await,
                "{image}: cancel query never appeared in PROCESSLIST"
            );
            let t0 = Instant::now();
            cancel_trigger.cancel();
            t0
        };
        let (res, t0) = tokio::join!(q_fut, mon_fut);
        let answer_elapsed = t0.elapsed();
        assert_eq!(res.unwrap_err().code, ConnectorErrorCode::Cancelled);
        let db_elapsed = wait_mysql_gone(&mut root, &pat_cancel, t0, Duration::from_secs(2))
            .await
            .unwrap_or_else(|| panic!("{image}: cancelled query still in PROCESSLIST after 2s"));
        println!(
            "mysql_cancel_stop[{image}]: answer={answer_elapsed:?} db_inactive={db_elapsed:?}"
        );

        // 2. Dropping the query future leaves no process in information_schema.processlist.
        let marker_drop = "d2d_mysql_drop_proc";
        let pat_drop = format!("%{marker_drop}%");
        let ctx_drop = ConnectorContext {
            project_id: Uuid::now_v7(),
            source_id: None,
            config: &config,
            secrets: &secrets,
            project_dir: None,
            cancel: CancellationToken::new(),
        };
        let req_drop = QueryRequest::raw(
            format!(
                "WITH RECURSIVE d(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM d WHERE n < 10) SELECT COUNT(*), '{marker_drop}' FROM d a, d b, d c, d d1, d e, d f, d g, d h, d i"
            ),
            Vec::new(),
            DEFAULT_QUERY_TIMEOUT,
        );
        let mut sink_drop = CollectSink::new(ResultLimits::default());
        {
            let fut = connector.query(&ctx_drop, &req_drop, &mut sink_drop);
            tokio::pin!(fut);
            tokio::select! {
                res = &mut fut => panic!("{image}: drop target query ended early: {res:?}"),
                () = async {
                    assert!(
                        wait_mysql_process(&mut root, &pat_drop).await,
                        "{image}: drop query never appeared in PROCESSLIST"
                    );
                } => {}
            }
        }
        let t_drop = Instant::now();
        let drop_elapsed = wait_mysql_gone(&mut root, &pat_drop, t_drop, Duration::from_secs(2))
            .await
            .unwrap_or_else(|| {
                panic!("{image}: dropped future query still in PROCESSLIST after 2s")
            });
        println!("mysql_drop_stop[{image}]: db_inactive={drop_elapsed:?}");

        // 3. Cutting a query by row limit leaves no process in information_schema.processlist.
        let marker_cut = "d2d_mysql_cut_proc";
        let pat_cut = format!("%{marker_cut}%");
        let ctx_cut = ConnectorContext {
            project_id: Uuid::now_v7(),
            source_id: None,
            config: &config,
            secrets: &secrets,
            project_dir: None,
            cancel: CancellationToken::new(),
        };
        // MySQL builds the hash table of one side before the first row. With nine tables that
        // takes longer than the query timeout, seven still give far more rows than it can send.
        let req_cut = QueryRequest::raw(
            format!(
                "WITH RECURSIVE d(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM d WHERE n < 10) SELECT a.n, '{marker_cut}' FROM d a, d b, d c, d d1, d e, d f, d g"
            ),
            Vec::new(),
            DEFAULT_QUERY_TIMEOUT,
        );
        let mut sink_cut = CollectSink::new(ResultLimits {
            max_rows: 5,
            ..ResultLimits::default()
        });
        connector
            .query(&ctx_cut, &req_cut, &mut sink_cut)
            .await
            .unwrap();
        assert_eq!(sink_cut.row_count(), 5);
        let t_cut = Instant::now();
        let cut_elapsed = wait_mysql_gone(&mut root, &pat_cut, t_cut, Duration::from_secs(2))
            .await
            .unwrap_or_else(|| panic!("{image}: cut query still in PROCESSLIST after 2s"));
        println!("mysql_cut_stop[{image}]: db_inactive={cut_elapsed:?}");

        let _ = root.disconnect().await;
    }
}

#[tokio::test]
#[ignore = "requires Docker daemon (MySQL 9.7)"]
async fn preview_100_4mb_rows_stays_bounded() {
    let read_hwm = || -> u64 {
        fs::read_to_string("/proc/self/status")
            .ok()
            .and_then(|s| {
                s.lines()
                    .find(|l| l.starts_with("VmHWM:"))
                    .and_then(|l| l.split_whitespace().nth(1))
                    .and_then(|v| v.parse().ok())
            })
            .unwrap_or(0)
    };

    if let (Ok(port_str), Ok(mode)) = (
        std::env::var("D2D_MYSQL_PREVIEW_MEM_PORT"),
        std::env::var("D2D_MYSQL_PREVIEW_MEM_MODE"),
    ) {
        let port: u16 = port_str.parse().unwrap();
        let ca_pem = std::env::var("D2D_MYSQL_PREVIEW_MEM_CA").unwrap();
        let start_hwm = read_hwm();
        let config = json!({
            "host": "127.0.0.1",
            "port": port,
            "database": "analytics",
            "username": "d2d_ro",
            "tls_mode": "require",
            "ca_cert": ca_pem,
            "tls_server_name": "localhost",
            "query_timeout_secs": 30,
        });
        let secrets = SecretMap::from_pairs([("password", "testpass1")]);
        let ctx = ConnectorContext {
            project_id: Uuid::now_v7(),
            source_id: None,
            config: &config,
            secrets: &secrets,
            project_dir: None,
            cancel: CancellationToken::new(),
        };
        let connector = MysqlConnector::new();
        match mode.as_str() {
            "preview_4mb" => {
                let page = connector
                    .preview_page(
                        &ctx,
                        &PreviewRequest {
                            table: TableRef {
                                database_name: "analytics".to_owned(),
                                schema_name: String::new(),
                                name: "big_preview".to_owned(),
                            },
                            page_size: 100,
                            cursor: None,
                            sort: Vec::new(),
                        },
                    )
                    .await
                    .unwrap();
                let peak_hwm = read_hwm();
                let delta_kib = peak_hwm.saturating_sub(start_hwm);
                println!(
                    "mysql_mem[preview_4mb]: start={:.1}MiB peak={:.1}MiB delta={:.1}MiB rows={}",
                    start_hwm as f64 / 1024.0,
                    peak_hwm as f64 / 1024.0,
                    delta_kib as f64 / 1024.0,
                    page.rows.len(),
                );
                assert_eq!(page.rows.len(), 2);
                // The next page starts after the key of the last row that fits.
                let marker = r#"{"order":[["id",false]],"values":[{"int":2}]}"#;
                assert_eq!(
                    page.next_cursor,
                    Some(data2dash_runner::connectors::PageCursor::Keyset(
                        marker.to_owned()
                    ))
                );
                assert!(
                    delta_kib < 100 * 1024,
                    "MySQL 100x4MB preview exceeded 100 MiB delta: {delta_kib} KiB"
                );
            }
            "preview_31mb" => {
                let err = connector
                    .preview_page(
                        &ctx,
                        &PreviewRequest {
                            table: TableRef {
                                database_name: "analytics".to_owned(),
                                schema_name: String::new(),
                                name: "row_31mb".to_owned(),
                            },
                            page_size: 10,
                            cursor: None,
                            sort: Vec::new(),
                        },
                    )
                    .await
                    .unwrap_err();
                let peak_hwm = read_hwm();
                let delta_kib = peak_hwm.saturating_sub(start_hwm);
                println!(
                    "mysql_mem[preview_31mb]: start={:.1}MiB peak={:.1}MiB delta={:.1}MiB err={:?}",
                    start_hwm as f64 / 1024.0,
                    peak_hwm as f64 / 1024.0,
                    delta_kib as f64 / 1024.0,
                    err.code,
                );
                assert_eq!(err.code, ConnectorErrorCode::RowTooLarge, "{err:?}");
                assert!(
                    delta_kib < 128 * 1024,
                    "MySQL 31MB preview exceeded 128 MiB delta: {delta_kib} KiB"
                );
            }
            "query_31mb" => {
                let mut sink = CollectSink::new(ResultLimits::default());
                let err = connector
                    .query(
                        &ctx,
                        &QueryRequest::raw(
                            "SELECT id, body FROM analytics.row_31mb".to_owned(),
                            Vec::new(),
                            DEFAULT_QUERY_TIMEOUT,
                        ),
                        &mut sink,
                    )
                    .await
                    .unwrap_err();
                let peak_hwm = read_hwm();
                let delta_kib = peak_hwm.saturating_sub(start_hwm);
                println!(
                    "mysql_mem[query_31mb]: start={:.1}MiB peak={:.1}MiB delta={:.1}MiB err={:?}",
                    start_hwm as f64 / 1024.0,
                    peak_hwm as f64 / 1024.0,
                    delta_kib as f64 / 1024.0,
                    err.code,
                );
                assert_eq!(err.code, ConnectorErrorCode::RowTooLarge, "{err:?}");
                assert!(
                    delta_kib < 128 * 1024,
                    "MySQL 31MB query exceeded 128 MiB delta: {delta_kib} KiB"
                );
            }
            other => panic!("unknown MySQL memory mode: {other}"),
        }
        return;
    }

    let c = MysqlContainer::start_with_args("mysql:9.7", &["--max-allowed-packet=67108864"]).await;
    c.seed().await;
    let mut root = c.root_conn().await;
    root.query_drop("CREATE TABLE analytics.big_preview (id INT PRIMARY KEY, body LONGTEXT)")
        .await
        .unwrap();
    root.query_drop(
        "INSERT INTO analytics.big_preview (id, body) \
         WITH RECURSIVE r(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM r WHERE n < 105) \
         SELECT n, REPEAT('x', 4194304) FROM r",
    )
    .await
    .unwrap();
    root.query_drop("CREATE TABLE analytics.row_31mb (id INT PRIMARY KEY, body LONGTEXT)")
        .await
        .unwrap();
    root.query_drop("INSERT INTO analytics.row_31mb VALUES (1, REPEAT('x', 32505856))")
        .await
        .unwrap();
    let _ = root.disconnect().await;

    let exe = std::env::current_exe().unwrap();
    for mode in ["preview_4mb", "preview_31mb", "query_31mb"] {
        let out = Command::new(&exe)
            .args([
                "--ignored",
                "--exact",
                "preview_100_4mb_rows_stays_bounded",
                "--nocapture",
            ])
            .env("D2D_MYSQL_PREVIEW_MEM_PORT", c.port.to_string())
            .env("D2D_MYSQL_PREVIEW_MEM_CA", &c.tls.ca_pem)
            .env("D2D_MYSQL_PREVIEW_MEM_MODE", mode)
            .output()
            .expect("spawn mysql preview memory subprocess");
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
#[ignore = "requires Docker daemon (MySQL 9.7 and MariaDB 12.3)"]
async fn quotes_in_values_do_not_change_the_query() {
    use data2dash_protocol::queries::{DateRange, ParamValue, RunParams};
    use data2dash_runner::queries::params::bind_query;
    use data2dash_sqlguard::Dialect;
    use std::collections::BTreeMap;
    use time::{Date, Month};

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

    for image in ["mysql:9.7", "mariadb:12.3"] {
        for no_backslash in [false, true] {
            let extra: &[&str] = if no_backslash {
                &["--sql-mode=NO_BACKSLASH_ESCAPES"]
            } else {
                &[]
            };
            let c = MysqlContainer::start_with_args(image, extra).await;
            c.seed().await;
            let mut root = c.root_conn().await;
            root.query_drop(
                "CREATE TABLE analytics.param_events (id INT PRIMARY KEY, name VARCHAR(100) NOT NULL, occurred_at DATETIME(3) NOT NULL)",
            )
            .await
            .unwrap();
            root.query_drop(
                "INSERT INTO analytics.param_events VALUES \
                 (1, 'Alice', '2026-12-31 00:00:00.000'), \
                 (2, 'Bob', '2026-12-31 23:59:59.999'), \
                 (3, 'Carol', '2027-01-01 00:00:00.000')",
            )
            .await
            .unwrap();
            let _ = root.disconnect().await;

            let config = tls_config(&c, "d2d_ro", Some("analytics"));
            let secrets = SecretMap::from_pairs([("password", "testpass1")]);
            let connector = MysqlConnector::new();
            let ctx = ConnectorContext {
                project_id: Uuid::now_v7(),
                source_id: None,
                config: &config,
                secrets: &secrets,
                project_dir: None,
                cancel: CancellationToken::new(),
            };

            for val in hostile {
                let mut values = BTreeMap::new();
                values.insert("v".to_owned(), ParamValue::Text(val.to_owned()));

                let bound_echo = bind_query(
                    "SELECT CONCAT(:v)",
                    Dialect::MySql,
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
                        &QueryRequest::checked(
                            bound_echo.query,
                            bound_echo.params,
                            DEFAULT_QUERY_TIMEOUT,
                        ),
                        &mut echo_sink,
                    )
                    .await
                    .unwrap();
                assert_eq!(echo_sink.row_json_values(0)[0], json!(val));

                let bound_filter = bind_query(
                    "SELECT id FROM analytics.param_events WHERE name = :v",
                    Dialect::MySql,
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

            let bound_range = bind_query(
                "SELECT id FROM analytics.param_events \
                 WHERE occurred_at >= :date_from AND occurred_at < :date_before ORDER BY id",
                Dialect::MySql,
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
                    &QueryRequest::checked(
                        bound_range.query,
                        bound_range.params,
                        DEFAULT_QUERY_TIMEOUT,
                    ),
                    &mut range_sink,
                )
                .await
                .unwrap();
            assert_eq!(
                range_sink.all_json_rows(),
                vec![vec![json!("1")], vec![json!("2")]]
            );
        }
    }
}

#[tokio::test]
#[ignore = "requires Docker daemon"]
async fn queries_stop_on_cancel_lost_call_and_sigterm() {
    use std::process::{Command, Stdio};
    use std::time::Instant;

    use bytes::Bytes;
    use data2dash_protocol::{
        Handlers, Item,
        handshake::{AuthChannel, receive_hello, send},
        identity::Challenge,
        message::Welcome,
        queries::{
            CancelAnswer, CancelQuery, EndState, QueryPlan, RunEvent, RunOwner, RunParams, RunQuery,
        },
        transport::{CloseReason, Frame, TransportError},
    };
    use data2dash_runner::{
        connect::ServerAddress, identity::IdentityFiles, queries::Engine as QueryEngine,
    };
    use futures_util::StreamExt;
    use serde::Serialize;
    use tokio::net::TcpListener;
    use tokio_tungstenite::{accept_async, tungstenite::Message as WsMessage};

    async fn active_sleep_count(db: &MysqlContainer) -> i64 {
        let mut conn = db.root_conn().await;
        let count: Option<i64> = conn
            .query_first(
                "SELECT COUNT(*) FROM information_schema.processlist \
                 WHERE INFO LIKE '%RECURSIVE%' AND ID <> CONNECTION_ID()",
            )
            .await
            .unwrap();
        let _ = conn.disconnect().await;
        count.unwrap_or(0)
    }

    async fn wait_for_sleep_count(db: &MysqlContainer, want: i64, limit: Duration) {
        let deadline = Instant::now() + limit;
        loop {
            if active_sleep_count(db).await == want {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for processlist slow query count == {want}"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    fn seal_mysql_secret(
        pub_keys: &data2dash_protocol::identity::PublicKeys,
        project_id: Uuid,
        port: u16,
    ) -> SealedSecret {
        let content = json!({
            "secrets": { "password": "qstop-ro-pass" },
            "destination": {
                "host": "127.0.0.1",
                "port": port,
                "database": "analytics",
                "tls_mode": "disable",
            },
        });
        let pk = <X25519HkdfSha256 as hpke::Kem>::PublicKey::from_bytes(&pub_keys.sealing_key.0)
            .unwrap();
        let aad = secret_aad(pub_keys, project_id, "mysql");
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

    let db = MysqlContainer::start_with_args("mysql:8.0", &[]).await;
    {
        let mut conn = db.root_conn().await;
        conn.query_drop("CREATE DATABASE IF NOT EXISTS analytics")
            .await
            .unwrap();
        conn.query_drop("CREATE USER 'qstop_ro'@'%' IDENTIFIED BY 'qstop-ro-pass'")
            .await
            .unwrap();
        conn.query_drop("GRANT SELECT ON analytics.* TO 'qstop_ro'@'%'")
            .await
            .unwrap();
        let _ = conn.disconnect().await;
    }

    let cfg = json!({
        "host": "127.0.0.1",
        "port": db.port,
        "database": "analytics",
        "username": "qstop_ro",
        "tls_mode": "disable",
    });

    // ------------------------------------------------------------------------
    // Part 1 & 2: cancel & lost call over Peer
    // ------------------------------------------------------------------------
    let dir = TempDir::new("mysql-qstop-peer");
    let layout = DataLayout::init(dir.path(), None).unwrap();
    let identity = Arc::new(
        IdentityFiles::open(layout.root())
            .unwrap()
            .identity()
            .unwrap(),
    );
    let secrets = Arc::new(SecretStore::open(&layout.secrets_dir()).unwrap());
    let projects = Arc::new(ProjectRegistry::open(&layout, None).unwrap());
    let mut registry = ConnectorRegistry::new();
    registry.register(Arc::new(MysqlConnector::new()));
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
        scripts: data2dash_runner::scripts::unavailable_for_context(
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
            kind: "mysql".to_owned(),
            config: cfg.clone(),
            sealed_secret: seal_mysql_secret(identity.public(), project_id, db.port),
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
        kind: "mysql".to_owned(),
        config: cfg.clone(),
        sql: slow_sql.to_owned(),
        params: RunParams::default(),
    })
    .unwrap();

    // Explicit cancel: cancel returns ONLY after MySQL query is gone.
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
    wait_for_sleep_count(&db, 1, Duration::from_secs(5)).await;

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
    assert_eq!(active_sleep_count(&db).await, 0);
    let end_cancelled = call_cancel.answer().await.unwrap();
    assert_eq!(end_cancelled.state, EndState::Cancelled);

    // Lost call: dropping RunQuery call stops the MySQL query within 2s.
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
    call_lost.send(Bytes::from(sleep_plan)).await.unwrap();
    call_lost.end_input().await.unwrap();
    assert!(matches!(
        call_lost.next().await.unwrap(),
        Some(Item::Event(RunEvent::Running))
    ));
    wait_for_sleep_count(&db, 1, Duration::from_secs(5)).await;
    drop(call_lost);
    wait_for_sleep_count(&db, 0, Duration::from_secs(2)).await;

    // ------------------------------------------------------------------------
    // Part 3: SIGTERM on real data2dash-runner process ends MySQL query before exit
    // ------------------------------------------------------------------------
    let runner_dir = TempDir::new("mysql-qstop-proc");
    let proc_layout = DataLayout::init(runner_dir.path(), None).unwrap();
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
        .env("D2D_DATA_DIR", runner_dir.path())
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
                kind: "mysql".to_owned(),
                config: cfg.clone(),
                sealed_secret: seal_mysql_secret(proc_identity.public(), proc_project, db.port),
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
        kind: "mysql".to_owned(),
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
    wait_for_sleep_count(&db, 1, Duration::from_secs(5)).await;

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
    assert_eq!(active_sleep_count(&db).await, 0);
    proc_peer.close(CloseReason::new(CloseReason::STOPPING, "test done"));
}

async fn verify_i1_and_parameter_matrix_for_image(image: &str) {
    use data2dash_protocol::queries::{
        EndState, ParamValue, RunEnd, RunEvent, RunOwner, RunParams,
    };
    use data2dash_runner::queries::{Engine as QueryEngine, params::Dialect, params::bind_query};
    use std::collections::BTreeMap;

    let db = MysqlContainer::start_with_args(image, &[]).await;
    {
        let mut conn = db.root_conn().await;
        conn.query_drop("CREATE DATABASE IF NOT EXISTS analytics")
            .await
            .unwrap();
        conn.query_drop("CREATE USER 'ro_ok'@'%' IDENTIFIED BY 'ro-pass'")
            .await
            .unwrap();
        conn.query_drop("GRANT SELECT ON analytics.* TO 'ro_ok'@'%'")
            .await
            .unwrap();
        conn.query_drop(
            "CREATE USER 'limited_ro'@'%' IDENTIFIED BY 'limited-pass' WITH MAX_USER_CONNECTIONS 1",
        )
        .await
        .unwrap();
        conn.query_drop("GRANT SELECT ON analytics.* TO 'limited_ro'@'%'")
            .await
            .unwrap();
        conn.query_drop(
            "CREATE TABLE analytics.matrix (
                id INT PRIMARY KEY,
                i_col INT NOT NULL,
                bi_col BIGINT NOT NULL,
                num_col DECIMAL(18,2) NOT NULL,
                dbl_col DOUBLE NOT NULL,
                txt_col VARCHAR(64) NOT NULL,
                date_col DATE NOT NULL,
                ts_col DATETIME(6) NOT NULL,
                tstz_col TIMESTAMP(6) NOT NULL
             )",
        )
        .await
        .unwrap();
        conn.query_drop(
            "INSERT INTO analytics.matrix VALUES
                (1, 10, 9007199254740993, 12.50, 2.5, 'alpha', '2026-01-31', '2026-01-31 05:30:00.000000', '2026-01-31 05:30:00.000000'),
                (2, 90, 9007199254740992, 90.00, 9.5, 'beta',  '2026-02-01', '2026-02-01 00:00:00.000000', '2026-02-01 00:00:00.000000')",
        )
        .await
        .unwrap();
        let _ = conn.disconnect().await;
    }

    async fn active_sleep_count(db: &MysqlContainer, user: &str) -> i64 {
        let mut conn = db.root_conn().await;
        let count: Option<i64> = conn
            .exec_first(
                "SELECT COUNT(*) FROM information_schema.PROCESSLIST \
                 WHERE USER = ? AND INFO LIKE '%RECURSIVE%' AND ID <> CONNECTION_ID()",
                (user,),
            )
            .await
            .unwrap();
        let _ = conn.disconnect().await;
        count.unwrap_or(0)
    }

    async fn wait_for_sleep_count(db: &MysqlContainer, user: &str, want: i64, limit: Duration) {
        let deadline = Instant::now() + limit;
        loop {
            if active_sleep_count(db, user).await >= want {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for {want} running queries for {user}"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    let connector = Arc::new(MysqlConnector::new());
    let dir = TempDir::new("mysql-i1-matrix");
    let layout = DataLayout::init(dir.path(), None).unwrap();
    let queries = Arc::new(QueryEngine::open(layout.results_dir()).unwrap());

    let slow_sql = "WITH RECURSIVE r AS (SELECT 1 AS n UNION ALL SELECT n + 1 FROM r WHERE n < 400) \
         SELECT COUNT(*) FROM r a JOIN r b ON 1 = 1 JOIN r c ON 1 = 1 JOIN r d ON 1 = 1";

    // Part 1 (I1): Normal cancel waits for the query to end on the server and returns Cancelled.
    {
        let project_id = Uuid::now_v7();
        let run_id = Uuid::now_v7();
        let mut handle = queries
            .submit(data2dash_runner::queries::RunSpec {
                run_id,
                project_id,
                owner: RunOwner::System,
                timeout_secs: 30,
                max_rows: 100,
                max_bytes: 1024 * 1024,
                source: data2dash_runner::queries::RunSource {
                    connector: connector.clone(),
                    source_id: Some(Uuid::now_v7()),
                    config: json!({
                        "host": "127.0.0.1",
                        "port": db.port,
                        "database": "analytics",
                        "username": "ro_ok",
                        "tls_mode": "disable",
                    }),
                    secrets: SecretMap::from_pairs([("password", "ro-pass")]),
                    project_dir: None,
                    query: bind_query(slow_sql, Dialect::MySql, &RunParams::default()).unwrap(),
                },
            })
            .unwrap();
        assert!(matches!(handle.next_event().await, Some(RunEvent::Running)));
        wait_for_sleep_count(&db, "ro_ok", 1, Duration::from_secs(5)).await;
        assert!(queries.cancel(project_id, run_id));
        let end = handle.wait_end().await;
        assert_eq!(end.state, EndState::Cancelled);
        assert_eq!(active_sleep_count(&db, "ro_ok").await, 0);
    }

    // Part 2 (I1): With MAX_USER_CONNECTIONS 1, KILL QUERY cannot open a 2nd connection and the
    // running statement does not exit cleanly; slot must stay held (blocking 5th per-project query)
    // until cancel_unconfirmed fires after 5s!
    {
        let project_id = Uuid::now_v7();
        let limited_run_id = Uuid::now_v7();
        let mut limited_handle = queries
            .submit(data2dash_runner::queries::RunSpec {
                run_id: limited_run_id,
                project_id,
                owner: RunOwner::System,
                timeout_secs: 60,
                max_rows: 100,
                max_bytes: 1024 * 1024,
                source: data2dash_runner::queries::RunSource {
                    connector: connector.clone(),
                    source_id: Some(Uuid::now_v7()),
                    config: json!({
                        "host": "127.0.0.1",
                        "port": db.port,
                        "database": "analytics",
                        "username": "limited_ro",
                        "tls_mode": "disable",
                    }),
                    secrets: SecretMap::from_pairs([("password", "limited-pass")]),
                    project_dir: None,
                    query: bind_query(slow_sql, Dialect::MySql, &RunParams::default()).unwrap(),
                },
            })
            .unwrap();
        assert!(matches!(
            limited_handle.next_event().await,
            Some(RunEvent::Running)
        ));
        wait_for_sleep_count(&db, "limited_ro", 1, Duration::from_secs(5)).await;

        // Fill remaining 3 project slots with slow ro_ok queries.
        let mut filler_ids = Vec::new();
        let mut filler_handles = Vec::new();
        for _ in 0..3 {
            let fid = Uuid::now_v7();
            let mut h = queries
                .submit(data2dash_runner::queries::RunSpec {
                    run_id: fid,
                    project_id,
                    owner: RunOwner::System,
                    timeout_secs: 60,
                    max_rows: 100,
                    max_bytes: 1024 * 1024,
                    source: data2dash_runner::queries::RunSource {
                        connector: connector.clone(),
                        source_id: Some(Uuid::now_v7()),
                        config: json!({
                            "host": "127.0.0.1",
                            "port": db.port,
                            "database": "analytics",
                            "username": "ro_ok",
                            "tls_mode": "disable",
                        }),
                        secrets: SecretMap::from_pairs([("password", "ro-pass")]),
                        project_dir: None,
                        query: bind_query(slow_sql, Dialect::MySql, &RunParams::default()).unwrap(),
                    },
                })
                .unwrap();
            assert!(matches!(h.next_event().await, Some(RunEvent::Running)));
            filler_ids.push(fid);
            filler_handles.push(h);
        }

        // 5th query on same project must wait in queue.
        let mut fifth = queries
            .submit(data2dash_runner::queries::RunSpec {
                run_id: Uuid::now_v7(),
                project_id,
                owner: RunOwner::System,
                timeout_secs: 30,
                max_rows: 100,
                max_bytes: 1024 * 1024,
                source: data2dash_runner::queries::RunSource {
                    connector: connector.clone(),
                    source_id: Some(Uuid::now_v7()),
                    config: json!({
                        "host": "127.0.0.1",
                        "port": db.port,
                        "database": "analytics",
                        "username": "ro_ok",
                        "tls_mode": "disable",
                    }),
                    secrets: SecretMap::from_pairs([("password", "ro-pass")]),
                    project_dir: None,
                    query: bind_query("SELECT 1", Dialect::MySql, &RunParams::default()).unwrap(),
                },
            })
            .unwrap();
        assert!(matches!(
            fifth.next_event().await,
            Some(RunEvent::Waiting { position: 1 })
        ));

        let cancel_at = Instant::now();
        assert!(queries.cancel(project_id, limited_run_id));
        tokio::time::sleep(Duration::from_millis(500)).await;
        // Must NOT settle in 7ms while limited_ro query still runs; 5th query must still be waiting!
        assert!(fifth.try_next_event().is_none());

        let end: RunEnd = limited_handle.wait_end().await;
        assert!(
            cancel_at.elapsed() >= Duration::from_secs(4),
            "{image}: cancel settled too fast while KILL QUERY was blocked: {:?}",
            end
        );
        assert_eq!(end.state, EndState::Failed);
        assert_eq!(
            end.error.as_ref().map(|e| e.code.as_str()),
            Some("cancel_unconfirmed")
        );

        // Once cancel_unconfirmed frees the slot, the 5th query immediately runs and succeeds!
        let fifth_end = fifth.wait_end().await;
        assert_eq!(fifth_end.state, EndState::Succeeded);

        for fid in filler_ids {
            assert!(queries.cancel(project_id, fid));
        }
        for mut h in filler_handles {
            let _ = h.wait_end().await;
        }

        // Clean up the limited_ro server connection if still tearing down.
        let mut admin = db.root_conn().await;
        let pids: Vec<u64> = admin
            .query("SELECT ID FROM information_schema.PROCESSLIST WHERE USER = 'limited_ro'")
            .await
            .unwrap();
        for pid in pids {
            let _ = admin.query_drop(format!("KILL {pid}")).await;
        }
        let _ = admin.disconnect().await;
    }

    // Part 3 (I2, I3 & I4): Run timeout sets DB limit past query_timeout_secs=1, and full
    // parameter-type vs column-type matrix.
    if !db.is_mariadb {
        let mut conn = db.root_conn().await;
        conn.query_drop("GRANT SELECT ON performance_schema.session_variables TO 'ro_ok'@'%'")
            .await
            .unwrap();
        let _ = conn.disconnect().await;
    }
    let cfg = json!({
        "host": "127.0.0.1",
        "port": db.port,
        "database": "analytics",
        "username": "ro_ok",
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
    let (var_sql, expected_var) = if db.is_mariadb {
        (
            "SELECT VARIABLE_VALUE FROM information_schema.SESSION_VARIABLES WHERE UPPER(VARIABLE_NAME) = 'MAX_STATEMENT_TIME'",
            "90",
        )
    } else {
        (
            "SELECT VARIABLE_VALUE FROM performance_schema.session_variables WHERE VARIABLE_NAME = 'max_execution_time'",
            "90000",
        )
    };
    let mut i2_sink = CollectSink::new(ResultLimits::default());
    connector
        .query(
            &ctx,
            &QueryRequest::raw(var_sql.to_owned(), Vec::new(), Duration::from_secs(90)),
            &mut i2_sink,
        )
        .await
        .unwrap();
    let got_var = i2_sink.row_json_values(0)[0].as_str().unwrap().to_owned();
    assert!(
        got_var == expected_var || got_var.starts_with(&format!("{expected_var}.")),
        "{image}: expected session limit {expected_var}, got {got_var}"
    );

    let cols = [
        "i_col", "bi_col", "num_col", "dbl_col", "txt_col", "date_col", "ts_col", "tstz_col",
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
            vec![("dbl_col", 1)],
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
        ("bool_true", ParamValue::Boolean(true), vec![]),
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
                &format!("SELECT id FROM analytics.matrix WHERE {col} = :p"),
                Dialect::MySql,
                &RunParams {
                    values: BTreeMap::from([("p".to_owned(), pval.clone())]),
                    date_range: None,
                },
            )
            .unwrap();
            let mut sink = CollectSink::new(ResultLimits::default());
            let res = connector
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
                    "{image} matrix ({pname} vs {col}) returned {} rows, expected {exp}",
                    sink.row_count()
                ),
                (Ok(()), None) => assert_eq!(
                    sink.row_count(),
                    0,
                    "{image} matrix ({pname} vs {col}) returned wrong rows: {:?}",
                    sink.rows
                ),
                (Err(e), None) => {
                    assert!(
                        matches!(
                            e.code,
                            ConnectorErrorCode::ValueError | ConnectorErrorCode::SyntaxError
                        ),
                        "{image}: unexpected error {:?} for ({pname} vs {col})",
                        e
                    );
                }
                (Err(e), Some(exp)) => panic!(
                    "{image} matrix ({pname} vs {col}) failed instead of returning {exp} rows: {e:?}"
                ),
            }
        }
    }
}

#[tokio::test]
#[ignore = "requires docker"]
async fn mysql_i1_max_user_connections_one_and_parameter_matrix() {
    verify_i1_and_parameter_matrix_for_image("mysql:8.0").await;
}

#[tokio::test]
#[ignore = "requires docker"]
async fn mariadb_i1_max_user_connections_one_and_parameter_matrix() {
    verify_i1_and_parameter_matrix_for_image("mariadb:12.3").await;
}
