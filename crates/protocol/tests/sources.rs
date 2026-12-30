use data2dash_protocol::{
    Request,
    identity::{Base64, PublicKeys},
    sources::{
        CanonicalType, CatalogHierarchy, CheckSourceConfig, CheckSourceConfigAnswer,
        ConnectionUrlSpec, ConnectorCategory, ConnectorDescriptor, ConnectorErrorCode,
        ConnectorErrorDetail, ConnectorPreset, DeleteSourceSecret, DeleteSourceSecretAnswer,
        DiscoverProgress, DiscoverSource, DiscoverSummary, DiscoveredColumn, DiscoveredForeignKey,
        DiscoveredTable, ErrorPosition, FieldGroup, FieldKind, FieldSpec, FieldValidation,
        FileInputSpec, ListConnectors, PutSourceSecret, PutSourceSecretAnswer, SealedSecret,
        SelectOption, SourceWarning, SqlDialect, TableKind, TestSource, TestSourceAnswer,
        WarningCode, WarningSeverity, secret_aad,
    },
};
use ed25519_dalek::SigningKey;
use serde_json::json;
use uuid::Uuid;

fn test_keys(seed: u8) -> PublicKeys {
    PublicKeys::sign(&SigningKey::from_bytes(&[seed; 32]), [seed + 10; 32])
}

#[test]
fn sealed_secret_debug_never_leaks_enc_or_ciphertext() {
    let sealed = SealedSecret {
        version: 1,
        enc: Base64([0x42; 32]),
        ciphertext: "c3VwZXItc2VjcmV0LWNpcGhlcnRleHQ=".to_owned(),
    };
    let debug = format!("{sealed:?}");
    assert_eq!(debug, "SealedSecret([REDACTED])");
    assert!(!debug.contains(&sealed.enc.encode()));
    assert!(!debug.contains(&sealed.ciphertext));

    let req = PutSourceSecret {
        idempotency_key: Uuid::nil(),
        project_id: Uuid::nil(),
        source_id: Uuid::nil(),
        kind: "postgres".to_owned(),
        config: json!({ "host": "db.example.com" }),
        sealed_secret: sealed.clone(),
    };
    let req_debug = format!("{req:?}");
    assert!(!req_debug.contains(&sealed.enc.encode()));
    assert!(!req_debug.contains(&sealed.ciphertext));
    assert!(req_debug.contains("[REDACTED]"));
}

#[test]
fn secret_aad_is_deterministic_and_domain_separated() {
    let keys_a = test_keys(1);
    let keys_b = test_keys(2);
    let project_a = Uuid::from_u128(1);
    let project_b = Uuid::from_u128(2);

    let aad = secret_aad(&keys_a, project_a, "postgres");
    assert_eq!(aad, secret_aad(&keys_a, project_a, "postgres"));
    assert_ne!(aad, secret_aad(&keys_b, project_a, "postgres"));
    assert_ne!(aad, secret_aad(&keys_a, project_b, "postgres"));
    assert_ne!(aad, secret_aad(&keys_a, project_a, "mysql"));

    // Concatenation boundary check: length-prefixing prevents ("ab","c") == ("a","bc").
    let swapped_signing_a = PublicKeys {
        signing_key: Base64([b'a'; 32]),
        sealing_key: Base64([b'b'; 32]),
        ..keys_a
    };
    assert_ne!(
        secret_aad(&swapped_signing_a, project_a, "postgres"),
        secret_aad(&keys_a, project_a, "postgres")
    );
    assert_ne!(
        secret_aad(&keys_a, project_a, "ab"),
        secret_aad(&keys_a, project_a, "abc")
    );
}

fn round_trip<T: serde::Serialize + serde::de::DeserializeOwned + PartialEq + std::fmt::Debug>(
    value: &T,
) {
    let json = serde_json::to_string(value).unwrap();
    let decoded: T = serde_json::from_str(&json).unwrap();
    assert_eq!(&decoded, value);
}

#[test]
fn all_protocol_messages_round_trip_json() {
    let list_req = ListConnectors {};
    assert_eq!(ListConnectors::KIND, "sources.list_connectors");
    assert_eq!(list_req.idempotency_key(), None);
    round_trip(&list_req);

    let descriptor = ConnectorDescriptor {
        kind: "postgres".to_owned(),
        display_name_key: "connectors.postgres.name".to_owned(),
        description_key: "connectors.postgres.description".to_owned(),
        category: ConnectorCategory::Database,
        dialect: Some(SqlDialect::PostgreSql),
        hierarchy: CatalogHierarchy::DatabaseSchemaTable,
        supports_preview: true,
        supports_query: true,
        fields: vec![
            FieldSpec {
                key: "password".to_owned(),
                label_key: "connectors.fields.password".to_owned(),
                help_key: Some("connectors.fields.password_help".to_owned()),
                placeholder: None,
                kind: FieldKind::Password,
                group: FieldGroup::Authentication,
                required: false,
                secret: true,
                destination: false,
                default_value: None,
                validation: Some(FieldValidation {
                    min: None,
                    max: None,
                    max_length: Some(512),
                    pattern: None,
                }),
                options: vec![],
            },
            FieldSpec {
                key: "sslmode".to_owned(),
                label_key: "connectors.fields.sslmode".to_owned(),
                help_key: None,
                placeholder: None,
                kind: FieldKind::Select,
                group: FieldGroup::Tls,
                required: true,
                secret: false,
                destination: true,
                default_value: Some(json!("require")),
                validation: None,
                options: vec![SelectOption {
                    value: "require".to_owned(),
                    label_key: "connectors.ssl.require".to_owned(),
                }],
            },
        ],
        presets: vec![ConnectorPreset {
            id: "local".to_owned(),
            label_key: "connectors.presets.local".to_owned(),
            defaults: json!({ "host": "127.0.0.1", "port": 5432 }),
        }],
        connection_url: Some(ConnectionUrlSpec {
            schemes: vec!["postgres".to_owned()],
            field: None,
        }),
        file_input: Some(FileInputSpec {
            extensions: vec!["sqlite".to_owned()],
            tables: false,
            import_field: Some("path".to_owned()),
        }),
        oauth: None,
        read_only_sql: Some("CREATE ROLE reader;".to_owned()),
    };
    round_trip(&vec![descriptor]);

    let sealed = SealedSecret {
        version: 1,
        enc: Base64([7; 32]),
        ciphertext: "AQID".to_owned(),
    };
    let check_req = CheckSourceConfig {
        project_id: Uuid::now_v7(),
        source_id: Some(Uuid::now_v7()),
        kind: "postgres".to_owned(),
        config: json!({ "host": "db.example.com" }),
    };
    assert_eq!(CheckSourceConfig::KIND, "sources.check_config");
    assert_eq!(check_req.idempotency_key(), None);
    round_trip(&check_req);
    round_trip(&CheckSourceConfigAnswer {});

    let test_req = TestSource {
        project_id: Uuid::now_v7(),
        source_id: Some(Uuid::now_v7()),
        kind: "postgres".to_owned(),
        config: json!({ "host": "db.example.com", "port": 5432 }),
        sealed_secret: Some(sealed.clone()),
    };
    assert_eq!(TestSource::KIND, "sources.test");
    assert_eq!(test_req.idempotency_key(), None);
    round_trip(&test_req);

    let test_ans = TestSourceAnswer {
        ok: false,
        server_version: Some("18.1".to_owned()),
        latency_ms: Some(12),
        warnings: vec![SourceWarning {
            code: WarningCode::WriteRights,
            severity: WarningSeverity::Warning,
            message_key: "warnings.write_rights".to_owned(),
            details: Some(json!({ "role": "analyst" })),
        }],
        error: Some(ConnectorErrorDetail {
            code: ConnectorErrorCode::SyntaxError,
            message: "syntax error".to_owned(),
            position: Some(ErrorPosition { line: 1, column: 8 }),
            hint_key: Some("hints.syntax".to_owned()),
        }),
    };
    round_trip(&test_ans);

    let put_key = Uuid::now_v7();
    let put_req = PutSourceSecret {
        idempotency_key: put_key,
        project_id: Uuid::now_v7(),
        source_id: Uuid::now_v7(),
        kind: "postgres".to_owned(),
        config: json!({ "host": "db.example.com" }),
        sealed_secret: sealed,
    };
    assert_eq!(PutSourceSecret::KIND, "sources.put_secret");
    assert_eq!(put_req.idempotency_key(), Some(put_key));
    round_trip(&put_req);
    round_trip(&PutSourceSecretAnswer {});

    let del_key = Uuid::now_v7();
    let del_req = DeleteSourceSecret {
        idempotency_key: del_key,
        source_id: Uuid::now_v7(),
    };
    assert_eq!(DeleteSourceSecret::KIND, "sources.delete_secret");
    assert_eq!(del_req.idempotency_key(), Some(del_key));
    round_trip(&del_req);
    round_trip(&DeleteSourceSecretAnswer { deleted: true });

    let disc_req = DiscoverSource {
        project_id: Uuid::now_v7(),
        source_id: Uuid::now_v7(),
        kind: "postgres".to_owned(),
        config: json!({ "host": "db.example.com" }),
    };
    assert_eq!(DiscoverSource::KIND, "sources.discover");
    assert_eq!(disc_req.idempotency_key(), None);
    round_trip(&disc_req);
    round_trip(&DiscoverProgress {
        tables_discovered: 42,
    });
    round_trip(&DiscoverSummary {
        schema_count: 2,
        table_count: 10,
        column_count: 55,
        warnings: vec![],
    });

    let table = DiscoveredTable {
        database_name: "analytics".to_owned(),
        schema_name: "public".to_owned(),
        name: "orders".to_owned(),
        kind: TableKind::Table,
        row_estimate: Some(1200),
        comment: Some("Customer orders".to_owned()),
        columns: vec![DiscoveredColumn {
            name: "id".to_owned(),
            ordinal_position: 1,
            data_type: "bigint".to_owned(),
            canonical_type: CanonicalType::Int64,
            nullable: false,
            is_primary_key: true,
            primary_key_position: Some(1),
            is_indexed: true,
            comment: None,
        }],
        foreign_keys: vec![DiscoveredForeignKey {
            constraint_name: "orders_customer_fk".to_owned(),
            from_columns: vec!["customer_id".to_owned()],
            to_database: "analytics".to_owned(),
            to_schema: "public".to_owned(),
            to_table: "customers".to_owned(),
            to_columns: vec!["id".to_owned()],
        }],
    };
    round_trip(&table);
}
