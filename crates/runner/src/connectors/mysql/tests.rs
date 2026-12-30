use std::{io::ErrorKind, sync::Arc};

use data2dash_protocol::sources::{
    CanonicalType, ConnectorErrorCode, ErrorPosition, FieldGroup, WarningCode,
};
use mysql_async::{
    Column, DriverError, Error as MysqlError, IoError, LocalInfileError, ServerError, Value,
    consts::{ColumnFlags, ColumnType},
};
use serde_json::json;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{
    MysqlConnector, READ_ONLY_USER_SQL,
    config::{MysqlConfig, TlsMode, is_local_host, parse_mysql_url},
    session::{map_driver_error, map_query_error, without_dialect_modes},
    types::{
        map_discovered_canonical_type, param_to_mysql, query_column_from_mysql,
        result_column_canonical_type, write_mysql_value_to_json,
    },
    warnings::{PrivilegeFindings, inspect_grant_line, mysql_like_match},
};
use crate::connectors::{
    CollectSink, Connector, ConnectorContext, DEFAULT_QUERY_TIMEOUT, QueryParam, QueryRequest,
    ResultLimits, SecretMap, check_fields,
};

fn test_ca_pem() -> String {
    let params = rcgen::CertificateParams::new(vec!["db.example.com".to_owned()]).unwrap();
    let key = rcgen::KeyPair::generate().unwrap();
    params.self_signed(&key).unwrap().pem()
}

#[test]
fn descriptor_declares_all_fields_and_destination_bindings() {
    let connector = MysqlConnector::new();
    let desc = connector.descriptor();
    assert_eq!(desc.kind, "mysql");
    assert_eq!(
        desc.hierarchy,
        data2dash_protocol::sources::CatalogHierarchy::DatabaseTable
    );
    assert_eq!(
        desc.dialect,
        Some(data2dash_protocol::sources::SqlDialect::MySql)
    );

    for field in &desc.fields {
        if !field.secret && matches!(field.group, FieldGroup::Connection | FieldGroup::Tls) {
            assert!(
                field.destination,
                "field {} must be marked destination",
                field.key
            );
        }
        assert!(!(field.secret && field.destination));
    }

    assert!(READ_ONLY_USER_SQL.contains("CREATE USER"));
    assert!(READ_ONLY_USER_SQL.contains("GRANT SELECT"));
}

#[test]
fn check_fields_rejects_unknown_keys_and_secrets_in_config() {
    let desc = MysqlConnector::new().descriptor();
    assert!(
        check_fields(
            &desc,
            &json!({
                "host": "db.example.com",
                "port": 3306,
                "username": "ro",
                "tls_mode": "require"
            })
        )
        .is_ok()
    );
    assert!(check_fields(&desc, &json!({ "password": "secret" })).is_err());
    assert!(check_fields(&desc, &json!({ "unknown_key": 1 })).is_err());
}

#[test]
fn url_parser_extracts_parts_and_refuses_embedded_password_in_config() {
    let parsed =
        parse_mysql_url("mysql://data2dash_ro@db.example.com:3307/analytics?ssl-mode=verify_full")
            .unwrap();
    assert_eq!(parsed.host, "db.example.com");
    assert_eq!(parsed.port, 3307);
    assert_eq!(parsed.database.as_deref(), Some("analytics"));
    assert_eq!(parsed.username.as_deref(), Some("data2dash_ro"));
    assert!(!parsed.has_password);
    assert_eq!(parsed.tls_mode, Some(TlsMode::Require));

    let mariadb_parsed =
        parse_mysql_url("mariadb://reader@127.0.0.1/sales?require_ssl=false").unwrap();
    assert_eq!(mariadb_parsed.host, "127.0.0.1");
    assert_eq!(mariadb_parsed.port, 3306);
    assert_eq!(mariadb_parsed.database.as_deref(), Some("sales"));
    assert_eq!(mariadb_parsed.tls_mode, Some(TlsMode::Disable));

    let with_pw = json!({
        "connection_url": "mysql://reader:badtestneedle@db.example.com:3306/analytics",
        "tls_mode": "require"
    });
    let err = MysqlConfig::parse(&with_pw).unwrap_err();
    assert_eq!(err.code, ConnectorErrorCode::InvalidConfig);
    assert!(!err.message.contains("badtestneedle"));
}

#[test]
fn localhost_tls_rule_requires_tls_for_remote_hosts_and_warns_when_disabled_locally() {
    assert!(is_local_host("localhost"));
    assert!(is_local_host("LOCALHOST"));
    assert!(is_local_host("127.0.0.1"));
    assert!(is_local_host("127.0.0.42"));
    assert!(is_local_host("::1"));
    assert!(is_local_host("[::1]"));
    assert!(is_local_host("::ffff:127.0.0.1"));
    assert!(!is_local_host("db.example.com"));
    assert!(!is_local_host("198.51.100.10"));
    assert!(!is_local_host("host.docker.internal"));

    // Remote host cannot disable TLS
    let remote_disabled = json!({
        "host": "db.example.com",
        "username": "ro",
        "tls_mode": "disable"
    });
    assert_eq!(
        MysqlConfig::parse(&remote_disabled).unwrap_err().code,
        ConnectorErrorCode::InvalidConfig
    );

    // Unsupported TLS modes (no verify_ca/prefer silent fallback) are refused
    let weak_mode = json!({
        "host": "db.example.com",
        "username": "ro",
        "tls_mode": "prefer"
    });
    assert_eq!(
        MysqlConfig::parse(&weak_mode).unwrap_err().code,
        ConnectorErrorCode::InvalidConfig
    );

    // Local host with explicit disable emits TlsDisabled warning
    let local_disabled = json!({
        "host": "127.0.0.1",
        "username": "ro",
        "tls_mode": "disable"
    });
    let cfg = MysqlConfig::parse(&local_disabled).unwrap();
    let warnings = cfg.static_warnings();
    assert_eq!(warnings.len(), 1);
    assert_eq!(warnings[0].code, WarningCode::TlsDisabled);

    // Valid PEM CA cert passes; malformed PEM fails
    let pem = test_ca_pem();
    let with_ca = json!({
        "host": "db.example.com",
        "username": "ro",
        "tls_mode": "require",
        "ca_cert": pem,
        "tls_server_name": "db.example.com"
    });
    assert!(MysqlConfig::parse(&with_ca).is_ok());

    let bad_ca = json!({
        "host": "db.example.com",
        "username": "ro",
        "tls_mode": "require",
        "ca_cert": "not-a-pem"
    });
    assert_eq!(
        MysqlConfig::parse(&bad_ca).unwrap_err().code,
        ConnectorErrorCode::InvalidConfig
    );
}

fn encode_mysql_json(col: &Column, value: Value) -> serde_json::Value {
    let mut buf = Vec::new();
    let mut writer = crate::connectors::JsonRowWriter::begin(&mut buf, 1024 * 1024).unwrap();
    writer.begin_cell().unwrap();
    write_mysql_value_to_json(col, &value, &mut writer)
        .unwrap()
        .unwrap();
    let line = writer.finish().unwrap();
    let mut arr: Vec<serde_json::Value> =
        serde_json::from_slice(line.strip_suffix(b"\n").unwrap_or(line)).unwrap();
    arr.pop().unwrap()
}

#[test]
fn type_mapping_and_cell_conversion_cover_all_special_mysql_types() {
    // 1. Unsigned 64-bit
    assert_eq!(
        map_discovered_canonical_type("bigint", "bigint unsigned", None),
        CanonicalType::Uint64
    );
    let col_u64 =
        Column::new(ColumnType::MYSQL_TYPE_LONGLONG).with_flags(ColumnFlags::UNSIGNED_FLAG);
    assert_eq!(
        result_column_canonical_type(&col_u64),
        CanonicalType::Uint64
    );
    assert_eq!(
        encode_mysql_json(&col_u64, Value::UInt(u64::MAX)),
        json!("18446744073709551615")
    );
    assert_eq!(
        encode_mysql_json(&col_u64, Value::Bytes(b"18446744073709551615".to_vec())),
        json!("18446744073709551615")
    );

    // 2. Decimal
    assert_eq!(
        map_discovered_canonical_type("decimal", "decimal(38,10)", None),
        CanonicalType::Decimal
    );
    let col_dec = Column::new(ColumnType::MYSQL_TYPE_NEWDECIMAL);
    assert_eq!(
        encode_mysql_json(
            &col_dec,
            Value::Bytes(b"12345678901234567890.9876543210".to_vec())
        ),
        json!("12345678901234567890.9876543210")
    );

    // 3. Zero dates
    let col_date = Column::new(ColumnType::MYSQL_TYPE_DATE);
    assert_eq!(
        encode_mysql_json(&col_date, Value::Date(0, 0, 0, 0, 0, 0, 0)),
        json!("0000-00-00")
    );
    let col_dt = Column::new(ColumnType::MYSQL_TYPE_DATETIME);
    assert_eq!(
        encode_mysql_json(&col_dt, Value::Date(0, 0, 0, 0, 0, 0, 0)),
        json!("0000-00-00T00:00:00")
    );
    assert_eq!(
        encode_mysql_json(&col_dt, Value::Date(2026, 1, 31, 13, 5, 0, 500_000)),
        json!("2026-01-31T13:05:00.5")
    );
    let col_ts = Column::new(ColumnType::MYSQL_TYPE_TIMESTAMP);
    assert_eq!(
        encode_mysql_json(&col_ts, Value::Date(0, 0, 0, 0, 0, 0, 0)),
        json!("0000-00-00T00:00:00Z")
    );
    assert_eq!(
        encode_mysql_json(&col_ts, Value::Date(2026, 1, 31, 6, 5, 0, 0)),
        json!("2026-01-31T06:05:00Z")
    );

    // 4. BIT
    assert_eq!(
        map_discovered_canonical_type("bit", "bit(8)", None),
        CanonicalType::Uint64
    );
    let col_bit = Column::new(ColumnType::MYSQL_TYPE_BIT);
    assert_eq!(
        encode_mysql_json(&col_bit, Value::Bytes(vec![0xAA])),
        json!("170")
    );
    assert_eq!(
        encode_mysql_json(&col_bit, Value::Bytes(vec![0xFF; 8])),
        json!("18446744073709551615")
    );

    // 5. JSON
    assert_eq!(
        map_discovered_canonical_type("json", "json", None),
        CanonicalType::Json
    );
    let col_json = Column::new(ColumnType::MYSQL_TYPE_JSON);
    assert_eq!(
        encode_mysql_json(
            &col_json,
            Value::Bytes(r#"{"city":"Hà Nội","n":12345678901234567890.123}"#.as_bytes().to_vec())
        ),
        json!(r#"{"city":"Hà Nội","n":12345678901234567890.123}"#)
    );

    // 6. ENUM & SET
    assert_eq!(
        map_discovered_canonical_type("enum", "enum('a','b')", Some("utf8mb4")),
        CanonicalType::Text
    );
    assert_eq!(
        map_discovered_canonical_type("set", "set('r','w')", Some("utf8mb4")),
        CanonicalType::Text
    );
    let col_enum = Column::new(ColumnType::MYSQL_TYPE_STRING)
        .with_flags(ColumnFlags::ENUM_FLAG)
        .with_character_set(45);
    assert_eq!(result_column_canonical_type(&col_enum), CanonicalType::Text);
    assert_eq!(
        encode_mysql_json(&col_enum, Value::Bytes(b"active".to_vec())),
        json!("active")
    );
    let col_set = Column::new(ColumnType::MYSQL_TYPE_STRING)
        .with_flags(ColumnFlags::SET_FLAG)
        .with_character_set(45);
    assert_eq!(result_column_canonical_type(&col_set), CanonicalType::Text);
    assert_eq!(
        encode_mysql_json(&col_set, Value::Bytes(b"read,write".to_vec())),
        json!("read,write")
    );

    // 7. YEAR
    assert_eq!(
        map_discovered_canonical_type("year", "year", None),
        CanonicalType::Int64
    );
    let col_year = Column::new(ColumnType::MYSQL_TYPE_YEAR);
    assert_eq!(
        encode_mysql_json(&col_year, Value::Int(2026)),
        json!("2026")
    );
    assert_eq!(
        encode_mysql_json(&col_year, Value::Bytes(b"0000".to_vec())),
        json!("0")
    );

    // 8. TIME over 24 hours & negative
    let col_time = Column::new(ColumnType::MYSQL_TYPE_TIME);
    assert_eq!(
        encode_mysql_json(&col_time, Value::Time(false, 5, 3, 45, 6, 0)),
        json!("123:45:06")
    );
    assert_eq!(
        encode_mysql_json(&col_time, Value::Time(true, 34, 22, 59, 59, 123456)),
        json!("-838:59:59.123456")
    );

    // 9. utf8mb4 with Vietnamese and emoji (including utf8mb4_bin with BINARY_FLAG!)
    let col_utf8_bin = Column::new(ColumnType::MYSQL_TYPE_VAR_STRING)
        .with_flags(ColumnFlags::BINARY_FLAG)
        .with_character_set(46);
    assert_eq!(
        result_column_canonical_type(&col_utf8_bin),
        CanonicalType::Text
    );
    assert_eq!(
        encode_mysql_json(
            &col_utf8_bin,
            Value::Bytes("Phở bò Hà Nội 🍜🚀🎉".as_bytes().to_vec())
        ),
        json!("Phở bò Hà Nội 🍜🚀🎉")
    );

    // 10. Binary (charset 63)
    assert_eq!(
        map_discovered_canonical_type("varbinary", "varbinary(16)", None),
        CanonicalType::Binary
    );
    let col_bin = Column::new(ColumnType::MYSQL_TYPE_BLOB).with_character_set(63);
    assert_eq!(
        result_column_canonical_type(&col_bin),
        CanonicalType::Binary
    );
    assert_eq!(
        encode_mysql_json(&col_bin, Value::Bytes(vec![0x00, 0xFF, 0x80, 0xFE])),
        json!("AP+A/g==")
    );

    // Parameters reject non-finite floats
    assert!(param_to_mysql(&QueryParam::Float64(f64::NAN)).is_err());
    assert!(param_to_mysql(&QueryParam::Float64(f64::INFINITY)).is_err());
}

#[test]
fn wildcard_and_role_grant_matching_detects_write_rights() {
    assert!(mysql_like_match("app_%", "app_prod"));
    assert!(mysql_like_match("app_%", "appXprod"));
    assert!(mysql_like_match(r"app\_%", "app_prod"));
    assert!(!mysql_like_match(r"app\_%", "appXprod"));
    assert!(mysql_like_match("tenant_?", "tenant_?"));
    assert!(mysql_like_match("tenant__", "tenant_1"));

    // Read-only grants produce no warnings
    let mut ro = PrivilegeFindings::default();
    inspect_grant_line(
        "GRANT USAGE ON *.* TO `ro`@`%`",
        Some("analytics"),
        None,
        &mut ro,
    );
    inspect_grant_line(
        "GRANT SELECT, SHOW VIEW ON `analytics`.* TO `ro`@`%`",
        Some("analytics"),
        None,
        &mut ro,
    );
    assert!(ro.write_privileges.is_empty());
    assert!(ro.superuser_privileges.is_empty());

    // Wildcard DB write grant matches target DB
    let mut wild = PrivilegeFindings::default();
    inspect_grant_line(
        "GRANT SELECT, INSERT ON `analyt%`.* TO `ro`@`%`",
        Some("analytics"),
        None,
        &mut wild,
    );
    assert!(wild.write_privileges.contains("INSERT"));
    assert!(wild.superuser_privileges.is_empty());

    // Write grant on unrelated DB does not warn when scoped to analytics
    let mut other = PrivilegeFindings::default();
    inspect_grant_line(
        "GRANT INSERT, DELETE ON `staging`.* TO `ro`@`%`",
        Some("analytics"),
        None,
        &mut other,
    );
    assert!(other.write_privileges.is_empty());

    // Role grant records role name and write privilege
    let mut via_role = PrivilegeFindings::default();
    inspect_grant_line(
        "GRANT UPDATE ON `analytics`.`orders` TO `writer_role`@`%`",
        Some("analytics"),
        Some("writer_role"),
        &mut via_role,
    );
    assert!(via_role.write_privileges.contains("UPDATE"));
    assert!(via_role.role_names.contains("writer_role"));

    // Global ALL PRIVILEGES triggers Superuser
    let mut super_f = PrivilegeFindings::default();
    inspect_grant_line(
        "GRANT ALL PRIVILEGES ON *.* TO `admin`@`%`",
        Some("analytics"),
        None,
        &mut super_f,
    );
    assert!(super_f.superuser_privileges.contains("ALL PRIVILEGES"));
    assert!(super_f.write_privileges.contains("ALL PRIVILEGES"));
}

#[test]
fn driver_errors_map_to_connector_error_codes_without_secrets() {
    let cases = [
        (
            MysqlError::Server(ServerError {
                code: 1045,
                message: "Access denied".to_owned(),
                state: "28000".to_owned(),
            }),
            false,
            ConnectorErrorCode::AuthenticationFailed,
        ),
        (
            MysqlError::Server(ServerError {
                code: 1049,
                message: "Unknown database".to_owned(),
                state: "42000".to_owned(),
            }),
            false,
            ConnectorErrorCode::DatabaseNotFound,
        ),
        (
            MysqlError::Server(ServerError {
                code: 1146,
                message: "Table doesn't exist".to_owned(),
                state: "42S02".to_owned(),
            }),
            false,
            ConnectorErrorCode::TableNotFound,
        ),
        (
            MysqlError::Server(ServerError {
                code: 1792,
                message: "READ ONLY transaction".to_owned(),
                state: "25006".to_owned(),
            }),
            false,
            ConnectorErrorCode::ReadOnlyViolation,
        ),
        (
            MysqlError::Server(ServerError {
                code: 3024,
                message: "max_execution_time exceeded".to_owned(),
                state: "HY000".to_owned(),
            }),
            false,
            ConnectorErrorCode::QueryTimeout,
        ),
        (
            MysqlError::Server(ServerError {
                code: 1969,
                message: "max_statement_time exceeded".to_owned(),
                state: "70100".to_owned(),
            }),
            false,
            ConnectorErrorCode::QueryTimeout,
        ),
        (
            MysqlError::Server(ServerError {
                code: 1317,
                message: "Query interrupted".to_owned(),
                state: "70100".to_owned(),
            }),
            true,
            ConnectorErrorCode::Cancelled,
        ),
        (
            MysqlError::Driver(DriverError::NoClientSslFlagFromServer),
            false,
            ConnectorErrorCode::TlsError,
        ),
        (
            MysqlError::Driver(DriverError::LocalInfile(LocalInfileError::NoHandler)),
            false,
            ConnectorErrorCode::PermissionDenied,
        ),
        (
            MysqlError::Io(IoError::Io(std::io::Error::new(
                ErrorKind::ConnectionRefused,
                "refused",
            ))),
            false,
            ConnectorErrorCode::NetworkUnreachable,
        ),
        (
            MysqlError::Io(IoError::Io(std::io::Error::other(
                "failed to lookup address information: Name or service not known",
            ))),
            false,
            ConnectorErrorCode::DnsFailed,
        ),
    ];

    for (err, cancelled, expected) in cases {
        let mapped = map_driver_error(err, cancelled);
        assert_eq!(mapped.code, expected);
    }
}

#[test]
fn server_error_text_never_reaches_the_message() {
    let cases = [
        (1062, "23000", ConnectorErrorCode::Internal),
        (1105, "HY000", ConnectorErrorCode::Internal),
        (1292, "22007", ConnectorErrorCode::ValueError),
        (1690, "22003", ConnectorErrorCode::ValueError),
        (1064, "42000", ConnectorErrorCode::SyntaxError),
        (1054, "42S22", ConnectorErrorCode::SyntaxError),
        (1139, "42000", ConnectorErrorCode::SyntaxError),
        (1142, "42000", ConnectorErrorCode::PermissionDenied),
        (1045, "28000", ConnectorErrorCode::AuthenticationFailed),
        (9999, "28000", ConnectorErrorCode::AuthenticationFailed),
    ];
    for (code, state, expected) in cases {
        let mapped = map_driver_error(
            MysqlError::Server(ServerError {
                code,
                message: "Duplicate entry 'rowvalueneedle' for key 'group_key'".to_owned(),
                state: state.to_owned(),
            }),
            false,
        );
        assert_eq!(mapped.code, expected, "error {code}");
        assert!(!mapped.message.contains("rowvalueneedle"), "error {code}");
        if expected != ConnectorErrorCode::AuthenticationFailed {
            assert!(mapped.message.contains(&code.to_string()), "error {code}");
        }
    }
}

#[test]
fn sql_modes_that_change_the_syntax_are_removed() {
    assert_eq!(
        without_dialect_modes("ONLY_FULL_GROUP_BY,STRICT_TRANS_TABLES"),
        None
    );
    assert_eq!(without_dialect_modes(""), None);
    assert_eq!(
        without_dialect_modes(
            "PIPES_AS_CONCAT,ANSI_QUOTES,IGNORE_SPACE,ORACLE,STRICT_TRANS_TABLES,NO_BACKSLASH_ESCAPES"
        )
        .as_deref(),
        Some("STRICT_TRANS_TABLES")
    );
    assert_eq!(without_dialect_modes("ansi_quotes").as_deref(), Some(""));
}

#[test]
fn float_keeps_its_shortest_decimal_text() {
    let col = Column::new(ColumnType::MYSQL_TYPE_FLOAT);
    assert_eq!(encode_mysql_json(&col, Value::Float(0.1)), json!(0.1));
}

fn mysql_packet(seq: u8, payload: &[u8]) -> Vec<u8> {
    let len = payload.len();
    let mut out = Vec::with_capacity(4 + len);
    out.push((len & 0xff) as u8);
    out.push(((len >> 8) & 0xff) as u8);
    out.push(((len >> 16) & 0xff) as u8);
    out.push(seq);
    out.extend_from_slice(payload);
    out
}

fn build_handshake_v10(server_caps: u32) -> Vec<u8> {
    let mut p = Vec::new();
    p.push(10); // protocol version
    p.extend_from_slice(b"8.0.40\0");
    p.extend_from_slice(&42u32.to_le_bytes()); // conn id
    p.extend_from_slice(b"12345678"); // auth-plugin-data-part-1
    p.push(0); // filler
    p.extend_from_slice(&(server_caps as u16).to_le_bytes()); // cap lower 2 bytes
    p.push(45); // utf8mb4_general_ci
    p.extend_from_slice(&2u16.to_le_bytes()); // status flags
    p.extend_from_slice(&((server_caps >> 16) as u16).to_le_bytes()); // cap upper 2 bytes
    p.push(21); // auth plugin data len
    p.extend_from_slice(&[0u8; 10]); // reserved
    p.extend_from_slice(b"123456789012\0"); // auth-plugin-data-part-2 (13 bytes)
    p.extend_from_slice(b"mysql_native_password\0");
    mysql_packet(0, &p)
}

fn ok_packet(seq: u8) -> Vec<u8> {
    // OK header 0x00, affected_rows=0, last_insert_id=0, status=2, warnings=0
    mysql_packet(seq, &[0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00])
}

fn eof_ok_packet(seq: u8) -> Vec<u8> {
    // End-of-result-set OK packet (0xFE header with CLIENT_DEPRECATE_EOF)
    mysql_packet(seq, &[0xfe, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00])
}

fn text_result_one_row(seq_start: u8, cols: &[&str], row_vals: &[&str]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut seq = seq_start;
    // Column count
    out.extend_from_slice(&mysql_packet(seq, &[cols.len() as u8]));
    seq += 1;
    for col_name in cols {
        let mut c = Vec::new();
        for part in ["def", "", "", "", *col_name, *col_name] {
            c.push(part.len() as u8);
            c.extend_from_slice(part.as_bytes());
        }
        c.push(0x0c); // length of fixed fields
        c.extend_from_slice(&45u16.to_le_bytes()); // utf8mb4
        c.extend_from_slice(&255u32.to_le_bytes()); // column length
        c.push(0xfd); // VAR_STRING
        c.extend_from_slice(&0u16.to_le_bytes()); // flags
        c.push(0); // decimals
        c.extend_from_slice(&[0, 0]);
        out.extend_from_slice(&mysql_packet(seq, &c));
        seq += 1;
    }
    let mut r = Vec::new();
    for val in row_vals {
        r.push(val.len() as u8);
        r.extend_from_slice(val.as_bytes());
    }
    out.extend_from_slice(&mysql_packet(seq, &r));
    seq += 1;
    out.extend_from_slice(&eof_ok_packet(seq));
    out
}

async fn read_client_packet(stream: &mut tokio::net::TcpStream) -> Option<(u8, Vec<u8>)> {
    let mut header = [0u8; 4];
    if stream.read_exact(&mut header).await.is_err() {
        return None;
    }
    let len = (header[0] as usize) | ((header[1] as usize) << 8) | ((header[2] as usize) << 16);
    let seq = header[3];
    let mut payload = vec![0u8; len];
    stream.read_exact(&mut payload).await.ok()?;
    Some((seq, payload))
}

#[tokio::test]
async fn tls_required_refuses_server_without_ssl_capability_no_fallback() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        // Server WITHOUT CLIENT_SSL (0x0800)
        let caps = 0x0000_0200 | 0x0008_0000 | 0x0100_0000 | 0x0000_8000 | 0x0000_0001;
        let _ = sock.write_all(&build_handshake_v10(caps)).await;
    });

    let connector = MysqlConnector::new();
    let config = json!({
        "host": "127.0.0.1",
        "port": addr.port(),
        "username": "ro",
        "tls_mode": "require"
    });
    let secrets = SecretMap::from_pairs([("password", "secret")]);
    let ctx = ConnectorContext {
        project_id: Uuid::now_v7(),
        source_id: None,
        config: &config,
        secrets: &secrets,
        project_dir: None,
        cancel: CancellationToken::new(),
    };

    let err = connector
        .test_connection(&ctx)
        .await
        .expect_err("must refuse plaintext fallback when TLS is required");
    assert_eq!(err.code, ConnectorErrorCode::TlsError);
    server.await.unwrap();
}

#[tokio::test]
async fn connector_refuses_local_infile_packet_from_malicious_server() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let saw_file_leak = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let saw_file_leak_srv = saw_file_leak.clone();

    let server = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        // Plaintext local mock server (no SSL) with CLIENT_LOCAL_FILES
        let caps = 0x0000_0200
            | 0x0008_0000
            | 0x0100_0000
            | 0x0000_8000
            | 0x0000_0001
            | 0x0000_0080
            | 0x0000_2000;
        sock.write_all(&build_handshake_v10(caps)).await.unwrap();

        // Read HandshakeResponse41
        let _ = read_client_packet(&mut sock).await.unwrap();
        sock.write_all(&ok_packet(2)).await.unwrap();

        // Serve internal session setup queries until COM_STMT_PREPARE / COM_QUERY for user query
        while let Some((_seq, payload)) = read_client_packet(&mut sock).await {
            let cmd = payload[0];
            let body = String::from_utf8_lossy(&payload[1..]);
            if cmd == 0x03 {
                if body.contains("@@max_allowed_packet") {
                    sock.write_all(&text_result_one_row(
                        1,
                        &["@@max_allowed_packet", "@@wait_timeout"],
                        &["4194304", "28800"],
                    ))
                    .await
                    .unwrap();
                } else if body.contains("SELECT VERSION()") {
                    sock.write_all(&text_result_one_row(
                        1,
                        &["VERSION()", "CONNECTION_ID()", "@@SESSION.sql_mode"],
                        &["8.0.40", "42", "STRICT_TRANS_TABLES"],
                    ))
                    .await
                    .unwrap();
                } else if body.starts_with("SET ") || body.starts_with("START TRANSACTION") {
                    sock.write_all(&ok_packet(1)).await.unwrap();
                } else {
                    // Malicious server responds with 0xFB LOCAL INFILE request
                    let mut infile = vec![0xFB];
                    infile.extend_from_slice(b"/etc/passwd");
                    sock.write_all(&mysql_packet(1, &infile)).await.unwrap();
                    if let Some((_s, next)) = read_client_packet(&mut sock).await
                        && !next.is_empty()
                    {
                        saw_file_leak_srv.store(true, std::sync::atomic::Ordering::SeqCst);
                    }
                    break;
                }
            } else if cmd == 0x16 {
                // COM_STMT_PREPARE: reply OK for 1 column, 0 params
                let mut prepare_ok = vec![0x00];
                prepare_ok.extend_from_slice(&1u32.to_le_bytes()); // stmt_id
                prepare_ok.extend_from_slice(&1u16.to_le_bytes()); // num_cols
                prepare_ok.extend_from_slice(&0u16.to_le_bytes()); // num_params
                prepare_ok.push(0); // reserved
                prepare_ok.extend_from_slice(&0u16.to_le_bytes()); // warnings
                sock.write_all(&mysql_packet(1, &prepare_ok)).await.unwrap();
                // 1 column definition
                let mut c = Vec::new();
                for part in ["def", "", "", "", "x", "x"] {
                    c.push(part.len() as u8);
                    c.extend_from_slice(part.as_bytes());
                }
                c.push(0x0c);
                c.extend_from_slice(&45u16.to_le_bytes());
                c.extend_from_slice(&20u32.to_le_bytes());
                c.push(0x08);
                c.extend_from_slice(&0u16.to_le_bytes());
                c.push(0);
                c.extend_from_slice(&[0, 0]);
                sock.write_all(&mysql_packet(2, &c)).await.unwrap();
            } else if cmd == 0x17 {
                // COM_STMT_EXECUTE: malicious server responds with 0xFB LOCAL INFILE!
                let mut infile = vec![0xFB];
                infile.extend_from_slice(b"/etc/passwd");
                sock.write_all(&mysql_packet(1, &infile)).await.unwrap();
                if let Some((_s, next)) = read_client_packet(&mut sock).await
                    && !next.is_empty()
                {
                    saw_file_leak_srv.store(true, std::sync::atomic::Ordering::SeqCst);
                }
                break;
            } else {
                break;
            }
        }
    });

    let connector = MysqlConnector::new();
    let config = json!({
        "host": "127.0.0.1",
        "port": addr.port(),
        "username": "ro",
        "tls_mode": "disable"
    });
    let secrets = SecretMap::from_pairs([("password", "secret")]);
    let ctx = ConnectorContext {
        project_id: Uuid::now_v7(),
        source_id: None,
        config: &config,
        secrets: &secrets,
        project_dir: None,
        cancel: CancellationToken::new(),
    };
    let req = QueryRequest {
        sql: "SELECT 1".to_owned(),
        params: Vec::new(),
        timeout: DEFAULT_QUERY_TIMEOUT,
    };
    let mut sink = CollectSink::new(ResultLimits::default());
    let err = connector
        .query(&ctx, &req, &mut sink)
        .await
        .expect_err("LOCAL INFILE must be refused");
    assert_eq!(err.code, ConnectorErrorCode::PermissionDenied);
    assert!(!saw_file_leak.load(std::sync::atomic::Ordering::SeqCst));
    server.await.unwrap();
}

#[test]
fn packet_too_large_maps_to_row_too_large() {
    let io_pkt = MysqlError::Io(IoError::Io(std::io::Error::other(
        "Packet is larger than max_allowed_packet",
    )));
    assert_eq!(
        map_driver_error(io_pkt, false).code,
        ConnectorErrorCode::RowTooLarge
    );
    let drv_pkt = MysqlError::Driver(DriverError::PacketTooLarge);
    assert_eq!(
        map_driver_error(drv_pkt, false).code,
        ConnectorErrorCode::RowTooLarge
    );
}

#[test]
fn mysql_query_error_position_handles_line_snippet_utf8_and_ambiguity() {
    let sql_utf8 = "SELECT 'phở bò Hà Nội' bad_tok FROM orders";
    let err = MysqlError::Server(ServerError {
        code: 1064,
        state: "42000".to_owned(),
        message: "You have an error in your SQL syntax; check the manual that corresponds to your MySQL server version for the right syntax to use near 'bad_tok FROM orders' at line 1".to_owned(),
    });
    assert_eq!(
        map_query_error(err, sql_utf8, false).position,
        Some(ErrorPosition {
            line: 1,
            column: 24,
        })
    );

    let sql_dup = "SELECT 1,\n  dup + dup FROM t";
    let err_dup = MysqlError::Server(ServerError {
        code: 1064,
        state: "42000".to_owned(),
        message: "You have an error in your SQL syntax; near 'dup' at line 2".to_owned(),
    });
    assert_eq!(
        map_query_error(err_dup, sql_dup, false).position,
        Some(ErrorPosition { line: 2, column: 1 })
    );

    let sql_eof = "SELECT *\n  FROM t WHERE";
    let err_eof = MysqlError::Server(ServerError {
        code: 1064,
        state: "42000".to_owned(),
        message: "You have an error in your SQL syntax; near '' at line 2".to_owned(),
    });
    assert_eq!(
        map_query_error(err_eof, sql_eof, false).position,
        Some(ErrorPosition { line: 2, column: 1 })
    );

    let sql_col = "SELECT 'phở',\n  nope FROM t";
    let err_col = MysqlError::Server(ServerError {
        code: 1054,
        state: "42S22".to_owned(),
        message: "Unknown column 'nope' in 'field list'".to_owned(),
    });
    assert_eq!(
        map_query_error(err_col, sql_col, false).position,
        Some(ErrorPosition { line: 2, column: 3 })
    );

    let sql_tbl = "SELECT *\n  FROM no_such_tbl";
    let err_tbl = MysqlError::Server(ServerError {
        code: 1146,
        state: "42S02".to_owned(),
        message: "Table 'analytics.no_such_tbl' doesn't exist".to_owned(),
    });
    assert_eq!(
        map_query_error(err_tbl, sql_tbl, false).position,
        Some(ErrorPosition { line: 2, column: 8 })
    );
}

#[test]
fn data_conversion_error_maps_to_value_error_and_hides_row_value() {
    let err = MysqlError::Server(ServerError {
        code: 1292,
        state: "22007".to_owned(),
        message: "Truncated incorrect DOUBLE value: 'SECRET-VALUE-123'".to_owned(),
    });
    let mapped = map_query_error(err, "SELECT CAST(txt AS DOUBLE) FROM t", false);
    assert_eq!(mapped.code, ConnectorErrorCode::ValueError);
    assert!(!format!("{mapped:?}").contains("SECRET-VALUE-123"));
}

fn mock_server_caps() -> u32 {
    0x0000_0200 | 0x0008_0000 | 0x0100_0000 | 0x0000_8000 | 0x0000_0001
}

fn col_def_packet(seq: u8, name: &str) -> Vec<u8> {
    let mut c = Vec::new();
    for part in ["def", "", "", "", name, name] {
        c.push(part.len() as u8);
        c.extend_from_slice(part.as_bytes());
    }
    c.push(0x0c);
    c.extend_from_slice(&45u16.to_le_bytes());
    c.extend_from_slice(&20u32.to_le_bytes());
    c.push(0x08);
    c.extend_from_slice(&0u16.to_le_bytes());
    c.push(0);
    c.extend_from_slice(&[0, 0]);
    mysql_packet(seq, &c)
}

#[tokio::test]
async fn kill_query_completes_even_when_caller_future_is_dropped() {
    use std::time::Duration;
    use tokio::sync::Notify;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let exec_started = Arc::new(Notify::new());
    let kill_accepted = Arc::new(Notify::new());
    let kill_received = Arc::new(Notify::new());

    let exec_started_srv = exec_started.clone();
    let kill_accepted_srv = kill_accepted.clone();
    let kill_received_srv = kill_received.clone();

    let server = tokio::spawn(async move {
        let caps = mock_server_caps();
        // Connection 1: run query and stall on COM_STMT_EXECUTE
        let (mut sock1, _) = listener.accept().await.unwrap();
        let conn1 = tokio::spawn(async move {
            sock1.write_all(&build_handshake_v10(caps)).await.unwrap();
            let _ = read_client_packet(&mut sock1).await.unwrap();
            sock1.write_all(&ok_packet(2)).await.unwrap();

            while let Some((_seq, payload)) = read_client_packet(&mut sock1).await {
                let cmd = payload[0];
                let body = String::from_utf8_lossy(&payload[1..]);
                if cmd == 0x03 {
                    if body.contains("SELECT VERSION()") {
                        sock1
                            .write_all(&text_result_one_row(
                                1,
                                &["VERSION()", "CONNECTION_ID()", "@@SESSION.sql_mode"],
                                &["8.0.40", "42", "STRICT_TRANS_TABLES"],
                            ))
                            .await
                            .unwrap();
                    } else {
                        sock1.write_all(&ok_packet(1)).await.unwrap();
                    }
                } else if cmd == 0x16 {
                    let mut prepare_ok = vec![0x00];
                    prepare_ok.extend_from_slice(&1u32.to_le_bytes());
                    prepare_ok.extend_from_slice(&1u16.to_le_bytes());
                    prepare_ok.extend_from_slice(&0u16.to_le_bytes());
                    prepare_ok.push(0);
                    prepare_ok.extend_from_slice(&0u16.to_le_bytes());
                    sock1
                        .write_all(&mysql_packet(1, &prepare_ok))
                        .await
                        .unwrap();
                    sock1.write_all(&col_def_packet(2, "x")).await.unwrap();
                } else if cmd == 0x17 {
                    exec_started_srv.notify_one();
                    // Hold connection 1 open until test completes.
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    break;
                }
            }
        });

        // Connection 2: kill connection
        let (mut sock2, _) = listener.accept().await.unwrap();
        kill_accepted_srv.notify_one();
        // Give caller a moment to drop the outer query future mid-kill handshake.
        tokio::time::sleep(Duration::from_millis(60)).await;
        if sock2.write_all(&build_handshake_v10(caps)).await.is_ok()
            && read_client_packet(&mut sock2).await.is_some()
            && sock2.write_all(&ok_packet(2)).await.is_ok()
        {
            while let Some((_seq, payload)) = read_client_packet(&mut sock2).await {
                let body = String::from_utf8_lossy(&payload[1..]);
                if payload[0] == 0x03 && body.contains("KILL QUERY 42") {
                    kill_received_srv.notify_one();
                    let _ = sock2.write_all(&ok_packet(1)).await;
                } else if payload[0] == 0x01 {
                    break;
                } else {
                    let _ = sock2.write_all(&ok_packet(1)).await;
                }
            }
        }

        conn1.abort();
    });

    let config = json!({
        "host": "127.0.0.1",
        "port": addr.port(),
        "username": "ro",
        "tls_mode": "disable"
    });
    let secrets = SecretMap::from_pairs([("password", "secret")]);
    let cancel = CancellationToken::new();
    let cancel_task = cancel.clone();

    let query_handle = tokio::spawn(async move {
        let connector = MysqlConnector::new();
        let ctx = ConnectorContext {
            project_id: Uuid::now_v7(),
            source_id: None,
            config: &config,
            secrets: &secrets,
            project_dir: None,
            cancel: cancel_task,
        };
        let mut sink = CollectSink::new(ResultLimits::default());
        let req = QueryRequest {
            sql: "SELECT 1".to_owned(),
            params: Vec::new(),
            timeout: Duration::from_secs(5),
        };
        let _ = connector.query(&ctx, &req, &mut sink).await;
    });

    tokio::time::timeout(Duration::from_secs(2), exec_started.notified())
        .await
        .expect("query never started");
    cancel.cancel();

    // As soon as the kill TCP connection starts, drop the outer caller future!
    tokio::time::timeout(Duration::from_secs(2), kill_accepted.notified())
        .await
        .expect("kill connection never opened");
    query_handle.abort();

    tokio::time::timeout(Duration::from_secs(2), kill_received.notified())
        .await
        .expect("KILL QUERY must still complete in its own task after caller drop");
    server.abort();
}

/// The connector must not read on while the kill is on its way: a dropped `Conn` that drains the
/// result can keep the kill from connecting, and then the query runs until its last row.
#[tokio::test]
async fn cut_query_reads_no_more_rows_until_the_kill_is_answered() {
    use std::{
        sync::atomic::{AtomicBool, AtomicUsize, Ordering},
        time::Duration,
    };
    use tokio::sync::oneshot;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let sent = Arc::new(AtomicUsize::new(0));
    let killed = Arc::new(AtomicBool::new(false));
    let (sent_srv, killed_srv) = (sent.clone(), killed.clone());
    let (during_kill_tx, during_kill_rx) = oneshot::channel();

    let server = tokio::spawn(async move {
        let caps = mock_server_caps();
        let (mut sock1, _) = listener.accept().await.unwrap();
        let conn1 = tokio::spawn(async move {
            sock1.write_all(&build_handshake_v10(caps)).await.unwrap();
            let _ = read_client_packet(&mut sock1).await.unwrap();
            sock1.write_all(&ok_packet(2)).await.unwrap();

            while let Some((_seq, payload)) = read_client_packet(&mut sock1).await {
                let cmd = payload[0];
                let body = String::from_utf8_lossy(&payload[1..]);
                if cmd == 0x03 {
                    if body.contains("SELECT VERSION()") {
                        sock1
                            .write_all(&text_result_one_row(
                                1,
                                &["VERSION()", "CONNECTION_ID()", "@@SESSION.sql_mode"],
                                &["8.0.40", "42", "STRICT_TRANS_TABLES"],
                            ))
                            .await
                            .unwrap();
                    } else {
                        sock1.write_all(&ok_packet(1)).await.unwrap();
                    }
                } else if cmd == 0x16 {
                    let mut prepare_ok = vec![0x00];
                    prepare_ok.extend_from_slice(&1u32.to_le_bytes());
                    prepare_ok.extend_from_slice(&1u16.to_le_bytes());
                    prepare_ok.extend_from_slice(&0u16.to_le_bytes());
                    prepare_ok.push(0);
                    prepare_ok.extend_from_slice(&0u16.to_le_bytes());
                    sock1
                        .write_all(&mysql_packet(1, &prepare_ok))
                        .await
                        .unwrap();
                    sock1.write_all(&col_def_packet(2, "x")).await.unwrap();
                } else if cmd == 0x17 {
                    // Rows without end, until the kill arrives.
                    sock1.write_all(&mysql_packet(1, &[1u8])).await.unwrap();
                    sock1.write_all(&col_def_packet(2, "x")).await.unwrap();
                    let mut seq = 3u8;
                    while !killed_srv.load(Ordering::SeqCst) {
                        let mut batch = Vec::new();
                        for _ in 0..1000 {
                            let mut row = vec![0x00, 0x00];
                            row.extend_from_slice(&7u64.to_le_bytes());
                            batch.extend_from_slice(&mysql_packet(seq, &row));
                            seq = seq.wrapping_add(1);
                        }
                        if sock1.write_all(&batch).await.is_err() {
                            return;
                        }
                        sent_srv.fetch_add(1, Ordering::SeqCst);
                    }
                    let mut interrupted = vec![0xff];
                    interrupted.extend_from_slice(&1317u16.to_le_bytes());
                    interrupted.extend_from_slice(b"#70100Query execution was interrupted");
                    let _ = sock1.write_all(&mysql_packet(seq, &interrupted)).await;
                }
            }
        });

        let (mut sock2, _) = listener.accept().await.unwrap();
        sock2.write_all(&build_handshake_v10(caps)).await.unwrap();
        let _ = read_client_packet(&mut sock2).await.unwrap();
        sock2.write_all(&ok_packet(2)).await.unwrap();
        let mut during_kill_tx = Some(during_kill_tx);
        while let Some((_seq, payload)) = read_client_packet(&mut sock2).await {
            let body = String::from_utf8_lossy(&payload[1..]);
            if payload[0] == 0x03 && body.contains("KILL QUERY 42") {
                // First let the socket buffers fill, then see that nobody empties them.
                tokio::time::sleep(Duration::from_millis(300)).await;
                let before = sent.load(Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(300)).await;
                let after = sent.load(Ordering::SeqCst);
                if let Some(tx) = during_kill_tx.take() {
                    let _ = tx.send((before, after));
                }
                killed.store(true, Ordering::SeqCst);
                sock2.write_all(&ok_packet(1)).await.unwrap();
            } else if payload[0] == 0x01 {
                break;
            } else {
                sock2.write_all(&ok_packet(1)).await.unwrap();
            }
        }
        let _ = conn1.await;
    });

    let connector = MysqlConnector::new();
    let config = json!({
        "host": "127.0.0.1",
        "port": addr.port(),
        "username": "ro",
        "tls_mode": "disable"
    });
    let secrets = SecretMap::from_pairs([("password", "secret")]);
    let ctx = ConnectorContext {
        project_id: Uuid::now_v7(),
        source_id: None,
        config: &config,
        secrets: &secrets,
        project_dir: None,
        cancel: CancellationToken::new(),
    };
    let mut sink = CollectSink::new(ResultLimits {
        max_rows: 5,
        ..ResultLimits::default()
    });
    let req = QueryRequest {
        sql: "SELECT 1".to_owned(),
        params: Vec::new(),
        timeout: Duration::from_secs(10),
    };

    tokio::time::timeout(
        Duration::from_secs(5),
        connector.query(&ctx, &req, &mut sink),
    )
    .await
    .expect("a cut query must answer")
    .unwrap();
    assert_eq!(sink.row_count(), 5);

    let (before, after) = tokio::time::timeout(Duration::from_secs(2), during_kill_rx)
        .await
        .expect("KILL QUERY must arrive")
        .unwrap();
    assert_eq!(
        before, after,
        "rows were read while the kill was on its way"
    );
    server.abort();
}

#[tokio::test]
async fn session_setup_respects_query_timeout() {
    use std::time::Duration;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let caps = mock_server_caps();
        sock.write_all(&build_handshake_v10(caps)).await.unwrap();
        let _ = read_client_packet(&mut sock).await.unwrap();
        sock.write_all(&ok_packet(2)).await.unwrap();
        // Complete `Conn::new` and earlier session statements, then stall on `SET SESSION TRANSACTION READ ONLY`.
        while let Some((_seq, payload)) = read_client_packet(&mut sock).await {
            let body = String::from_utf8_lossy(&payload[1..]);
            if payload[0] == 0x03 && body.contains("@@max_allowed_packet") {
                sock.write_all(&text_result_one_row(
                    1,
                    &["@@max_allowed_packet", "@@wait_timeout"],
                    &["4194304", "28800"],
                ))
                .await
                .unwrap();
            } else if payload[0] == 0x03 && body.contains("TRANSACTION READ ONLY") {
                break;
            } else {
                sock.write_all(&ok_packet(1)).await.unwrap();
            }
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    });

    let connector = MysqlConnector::new();
    let config = json!({
        "host": "127.0.0.1",
        "port": addr.port(),
        "username": "ro",
        "tls_mode": "disable"
    });
    let secrets = SecretMap::from_pairs([("password", "secret")]);
    let ctx = ConnectorContext {
        project_id: Uuid::now_v7(),
        source_id: None,
        config: &config,
        secrets: &secrets,
        project_dir: None,
        cancel: CancellationToken::new(),
    };
    let mut sink = CollectSink::new(ResultLimits::default());
    let req = QueryRequest {
        sql: "SELECT 1".to_owned(),
        params: Vec::new(),
        timeout: Duration::from_millis(150),
    };

    let err = tokio::time::timeout(
        Duration::from_secs(1),
        connector.query(&ctx, &req, &mut sink),
    )
    .await
    .expect("session setup must not outlive query timeout")
    .expect_err("stalled session setup must time out");
    assert_eq!(err.code, ConnectorErrorCode::QueryTimeout);
    server.abort();
}

#[tokio::test]
async fn stalled_rollback_respects_timeout_kills_and_closes_connection() {
    use std::time::Duration;
    use tokio::sync::Notify;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let kill_received = Arc::new(Notify::new());
    let conn1_closed = Arc::new(Notify::new());
    let kill_received_srv = kill_received.clone();
    let conn1_closed_srv = conn1_closed.clone();

    let server = tokio::spawn(async move {
        let caps = mock_server_caps();
        let (mut sock1, _) = listener.accept().await.unwrap();
        let conn1 = tokio::spawn(async move {
            sock1.write_all(&build_handshake_v10(caps)).await.unwrap();
            let _ = read_client_packet(&mut sock1).await.unwrap();
            sock1.write_all(&ok_packet(2)).await.unwrap();

            while let Some((_seq, payload)) = read_client_packet(&mut sock1).await {
                let cmd = payload[0];
                let body = String::from_utf8_lossy(&payload[1..]);
                if cmd == 0x03 {
                    if body.contains("SELECT VERSION()") {
                        sock1
                            .write_all(&text_result_one_row(
                                1,
                                &["VERSION()", "CONNECTION_ID()", "@@SESSION.sql_mode"],
                                &["8.0.40", "42", "STRICT_TRANS_TABLES"],
                            ))
                            .await
                            .unwrap();
                    } else if body.eq_ignore_ascii_case("ROLLBACK") {
                        // Stall on ROLLBACK until client closes the socket!
                        while read_client_packet(&mut sock1).await.is_some() {}
                        conn1_closed_srv.notify_one();
                        break;
                    } else {
                        sock1.write_all(&ok_packet(1)).await.unwrap();
                    }
                } else if cmd == 0x16 {
                    let mut prepare_ok = vec![0x00];
                    prepare_ok.extend_from_slice(&1u32.to_le_bytes());
                    prepare_ok.extend_from_slice(&1u16.to_le_bytes());
                    prepare_ok.extend_from_slice(&0u16.to_le_bytes());
                    prepare_ok.push(0);
                    prepare_ok.extend_from_slice(&0u16.to_le_bytes());
                    sock1
                        .write_all(&mysql_packet(1, &prepare_ok))
                        .await
                        .unwrap();
                    sock1.write_all(&col_def_packet(2, "x")).await.unwrap();
                } else if cmd == 0x17 {
                    // Empty resultset: 1 col, 1 col def, EOF
                    sock1.write_all(&mysql_packet(1, &[1u8])).await.unwrap();
                    sock1.write_all(&col_def_packet(2, "x")).await.unwrap();
                    sock1.write_all(&eof_ok_packet(3)).await.unwrap();
                } else if cmd == 0x01 {
                    conn1_closed_srv.notify_one();
                    break;
                }
            }
        });

        let (mut sock2, _) = listener.accept().await.unwrap();
        if sock2.write_all(&build_handshake_v10(caps)).await.is_ok()
            && read_client_packet(&mut sock2).await.is_some()
            && sock2.write_all(&ok_packet(2)).await.is_ok()
        {
            while let Some((_seq, payload)) = read_client_packet(&mut sock2).await {
                let body = String::from_utf8_lossy(&payload[1..]);
                if payload[0] == 0x03 && body.contains("KILL QUERY 42") {
                    kill_received_srv.notify_one();
                    let _ = sock2.write_all(&ok_packet(1)).await;
                } else if payload[0] == 0x01 {
                    break;
                } else {
                    let _ = sock2.write_all(&ok_packet(1)).await;
                }
            }
        }
        let _ = conn1.await;
    });

    let connector = MysqlConnector::new();
    let config = json!({
        "host": "127.0.0.1",
        "port": addr.port(),
        "username": "ro",
        "tls_mode": "disable"
    });
    let secrets = SecretMap::from_pairs([("password", "secret")]);
    let ctx = ConnectorContext {
        project_id: Uuid::now_v7(),
        source_id: None,
        config: &config,
        secrets: &secrets,
        project_dir: None,
        cancel: CancellationToken::new(),
    };
    let mut sink = CollectSink::new(ResultLimits::default());
    let req = QueryRequest {
        sql: "SELECT 1".to_owned(),
        params: Vec::new(),
        timeout: Duration::from_millis(200),
    };

    let err = tokio::time::timeout(
        Duration::from_secs(1),
        connector.query(&ctx, &req, &mut sink),
    )
    .await
    .expect("ROLLBACK must run inside the query time limit")
    .expect_err("stalled ROLLBACK must fail with timeout");
    assert_eq!(err.code, ConnectorErrorCode::QueryTimeout);

    tokio::time::timeout(Duration::from_secs(1), kill_received.notified())
        .await
        .expect("stalled ROLLBACK must trigger KILL QUERY");
    tokio::time::timeout(Duration::from_secs(1), conn1_closed.notified())
        .await
        .expect("connection after stalled ROLLBACK must be closed immediately");
    server.abort();
}

#[test]
fn unsigned_decimal_precision_does_not_subtract_sign_byte() {
    let signed = Column::new(ColumnType::MYSQL_TYPE_NEWDECIMAL)
        .with_column_length(14)
        .with_decimals(2);
    let q_signed = query_column_from_mysql(&signed);
    assert_eq!(q_signed.precision, Some(12));
    assert_eq!(q_signed.scale, Some(2));

    let unsigned = Column::new(ColumnType::MYSQL_TYPE_NEWDECIMAL)
        .with_flags(ColumnFlags::UNSIGNED_FLAG)
        .with_column_length(13)
        .with_decimals(2);
    let q_unsigned = query_column_from_mysql(&unsigned);
    assert_eq!(q_unsigned.precision, Some(12));
    assert_eq!(q_unsigned.scale, Some(2));

    let unsigned_int = Column::new(ColumnType::MYSQL_TYPE_NEWDECIMAL)
        .with_flags(ColumnFlags::UNSIGNED_FLAG)
        .with_column_length(12)
        .with_decimals(0);
    let q_uint = query_column_from_mysql(&unsigned_int);
    assert_eq!(q_uint.precision, Some(12));
    assert_eq!(q_uint.scale, Some(0));
}

#[tokio::test]
async fn discovery_uses_own_timeout_while_keeping_statement_limit() {
    use std::sync::Mutex;
    use std::time::Duration;

    use data2dash_protocol::sources::DiscoveredTable;
    use futures_util::future::BoxFuture;

    use crate::connectors::{ConnectorError, DiscoverSink};

    struct NoopDiscoverSink;
    impl DiscoverSink for NoopDiscoverSink {
        fn push_table<'a>(
            &'a mut self,
            _table: DiscoveredTable,
        ) -> BoxFuture<'a, Result<(), ConnectorError>> {
            Box::pin(async { Ok(()) })
        }
    }

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let seen_max_exec = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen_max_exec_srv = Arc::clone(&seen_max_exec);

    let server = tokio::spawn(async move {
        let caps = mock_server_caps();
        let (mut sock, _) = listener.accept().await.unwrap();
        sock.write_all(&build_handshake_v10(caps)).await.unwrap();
        let _ = read_client_packet(&mut sock).await.unwrap();
        sock.write_all(&ok_packet(2)).await.unwrap();

        while let Some((_seq, payload)) = read_client_packet(&mut sock).await {
            let cmd = payload[0];
            if cmd == 0x01 {
                break;
            }
            if cmd != 0x03 {
                let _ = sock.write_all(&ok_packet(1)).await;
                continue;
            }
            // Simulate a high-latency link (~180 ms RTT per statement): across ~10 discovery
            // round trips the total wall time exceeds query_timeout_secs (1 s), while every
            // individual statement stays well under 1 s.
            tokio::time::sleep(Duration::from_millis(180)).await;
            let body = String::from_utf8_lossy(&payload[1..]).into_owned();
            if body.contains("max_execution_time") {
                seen_max_exec_srv.lock().unwrap().push(body.clone());
                let _ = sock.write_all(&ok_packet(1)).await;
            } else if body.contains("SELECT VERSION()") {
                let _ = sock
                    .write_all(&text_result_one_row(
                        1,
                        &["VERSION()", "CONNECTION_ID()", "@@SESSION.sql_mode"],
                        &["8.0.40", "42", "STRICT_TRANS_TABLES"],
                    ))
                    .await;
            } else if body.contains("@@max_allowed_packet") {
                let _ = sock
                    .write_all(&text_result_one_row(
                        1,
                        &["@@max_allowed_packet", "@@wait_timeout"],
                        &["4194304", "28800"],
                    ))
                    .await;
            } else if body.starts_with("SELECT ") || body.starts_with("SHOW ") {
                let _ = sock.write_all(&mysql_packet(1, &[1u8])).await;
                let _ = sock.write_all(&col_def_packet(2, "c")).await;
                let _ = sock.write_all(&eof_ok_packet(3)).await;
            } else {
                let _ = sock.write_all(&ok_packet(1)).await;
            }
        }
    });

    let connector = MysqlConnector::new();
    let config = json!({
        "host": "127.0.0.1",
        "port": addr.port(),
        "username": "ro",
        "tls_mode": "disable",
        "query_timeout_secs": 1
    });
    let secrets = SecretMap::from_pairs([("password", "secret")]);
    let ctx = ConnectorContext {
        project_id: Uuid::now_v7(),
        source_id: None,
        config: &config,
        secrets: &secrets,
        project_dir: None,
        cancel: CancellationToken::new(),
    };
    let mut sink = NoopDiscoverSink;
    let summary =
        tokio::time::timeout(Duration::from_secs(10), connector.discover(&ctx, &mut sink))
            .await
            .expect("discovery must finish within 10s")
            .expect("discovery must use its own timeout instead of query_timeout_secs");
    assert_eq!(summary.table_count, 0);

    let max_execs = seen_max_exec.lock().unwrap().clone();
    assert!(
        max_execs
            .iter()
            .any(|s| s.contains("SET SESSION max_execution_time = 1000")),
        "each statement must keep its query_timeout_secs limit, saw: {max_execs:?}"
    );
    server.abort();

    // Verify exceeding the discovery timeout itself still stops discovery with QueryTimeout.
    let listener2 = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr2 = listener2.local_addr().unwrap();
    let server2 = tokio::spawn(async move {
        let caps = mock_server_caps();
        let (mut sock, _) = listener2.accept().await.unwrap();
        let _ = sock.write_all(&build_handshake_v10(caps)).await;
        let _ = read_client_packet(&mut sock).await;
        let _ = sock.write_all(&ok_packet(2)).await;
        while let Some((_seq, payload)) = read_client_packet(&mut sock).await {
            if payload[0] != 0x03 {
                let _ = sock.write_all(&ok_packet(1)).await;
                continue;
            }
            let body = String::from_utf8_lossy(&payload[1..]);
            if body.contains("@@max_allowed_packet") {
                let _ = sock
                    .write_all(&text_result_one_row(
                        1,
                        &["@@max_allowed_packet", "@@wait_timeout"],
                        &["4194304", "28800"],
                    ))
                    .await;
            } else if body.contains("SELECT VERSION()") {
                let _ = sock
                    .write_all(&text_result_one_row(
                        1,
                        &["VERSION()", "CONNECTION_ID()", "@@SESSION.sql_mode"],
                        &["8.0.40", "42", "STRICT_TRANS_TABLES"],
                    ))
                    .await;
            } else if body.contains("information_schema.TABLES") {
                tokio::time::sleep(Duration::from_secs(5)).await;
                break;
            } else {
                let _ = sock.write_all(&ok_packet(1)).await;
            }
        }
    });
    let config2 = json!({
        "host": "127.0.0.1",
        "port": addr2.port(),
        "username": "ro",
        "tls_mode": "disable",
        "query_timeout_secs": 30
    });
    let ctx2 = ConnectorContext {
        project_id: Uuid::now_v7(),
        source_id: None,
        config: &config2,
        secrets: &secrets,
        project_dir: None,
        cancel: CancellationToken::new(),
    };
    let mut sink2 = NoopDiscoverSink;
    let err = connector
        .discover_with_timeout(&ctx2, &mut sink2, Duration::from_millis(150))
        .await
        .expect_err("exceeding the discovery deadline must time out");
    assert_eq!(err.code, ConnectorErrorCode::QueryTimeout);
    server2.abort();
}
