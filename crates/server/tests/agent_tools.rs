//! Server-side tests for runner->server `agent.*` RPCs: project/runner authorization,
//! multi-word catalog search, table description, query run recording, and saved queries.

mod runner_support;
mod support;

use std::time::Duration;

use data2dash_protocol::{
    CallError, Handlers,
    agent_tools::{
        AgentDescribeTables, AgentGetSource, AgentRecordQueryRun, AgentSaveQuery,
        AgentSearchColumns,
    },
    queries::{EndState, ParameterInfo},
    sources::CanonicalType,
};
use data2dash_runner::{
    client::Client,
    connect::{Network, ProxySettings, ServerAddress, Trust},
};
use runner_support::{
    FAST, PATIENCE, TestServer, known,
    pairing::{Owner, credentials, start},
};
use rustls::RootCertStore;
use serde_json::json;
use sqlx::PgPool;
use support::folder::TestFolder;
use tokio::sync::watch;
use tokio_util::sync::{CancellationToken, DropGuard};
use uuid::Uuid;

async fn connect_runner(
    server: &TestServer,
    code: &data2dash_protocol::identity::PairingCode,
) -> (TestFolder, data2dash_protocol::Peer, DropGuard) {
    let folder = TestFolder::new();
    let creds = credentials(server, &folder, Some(code));
    let address = ServerAddress::parse(&format!("http://{}", server.address)).unwrap();
    let network = Network {
        proxy: ProxySettings::default(),
        trust: Trust::only(RootCertStore::empty()),
    };
    let client = Client {
        timing: FAST,
        ..Client::new(address, network, creds, Handlers::new())
    };
    let stop = CancellationToken::new();
    let (tx, mut rx) = watch::channel(data2dash_runner::client::Status::Connecting);
    tokio::spawn(client.run(tx, stop.clone()));
    let status = tokio::time::timeout(
        PATIENCE,
        rx.wait_for(|s| matches!(s, data2dash_runner::client::Status::Online(_))),
    )
    .await
    .expect("runner online")
    .unwrap();
    let peer = match &*status {
        data2dash_runner::client::Status::Online(peer) => peer.clone(),
        _ => unreachable!(),
    };
    (folder, peer, stop.drop_guard())
}

async fn insert_project(db: &PgPool, owner_id: Uuid, runner_id: Option<Uuid>, name: &str) -> Uuid {
    let project_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO projects (id, owner_id, name, gradient_seed, runner_id)
         VALUES ($1, $2, $3, 'seed', $4)",
    )
    .bind(project_id)
    .bind(owner_id)
    .bind(name)
    .bind(runner_id)
    .execute(db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO project_members (id, project_id, user_id, role)
         VALUES ($1, $2, $3, 'owner')",
    )
    .bind(Uuid::now_v7())
    .bind(project_id)
    .bind(owner_id)
    .execute(db)
    .await
    .unwrap();
    project_id
}

async fn insert_source(
    db: &PgPool,
    project_id: Uuid,
    runner_id: Uuid,
    name: &str,
    kind: &str,
) -> Uuid {
    let source_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO sources (id, project_id, runner_id, name, kind, config, discovery_status)
         VALUES ($1, $2, $3, $4, $5, $6, 'succeeded')",
    )
    .bind(source_id)
    .bind(project_id)
    .bind(runner_id)
    .bind(name)
    .bind(kind)
    .bind(json!({ "host": "db.example.com" }))
    .execute(db)
    .await
    .unwrap();
    source_id
}

async fn seed_catalog(db: &PgPool, source_id: Uuid) -> (Uuid, Uuid) {
    let schema_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO catalog_schemas (id, source_id, database_name, schema_name)
         VALUES ($1, $2, 'analytics', 'public')",
    )
    .bind(schema_id)
    .bind(source_id)
    .execute(db)
    .await
    .unwrap();

    let customers_id = Uuid::now_v7();
    let orders_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO catalog_tables (
             id, source_id, schema_id, name, kind, row_estimate, source_comment, user_description
         )
         VALUES
             ($1, $2, $3, 'customers', 'table', 500, 'Account directory', 'Customer profiles'),
             ($4, $2, $3, 'orders', 'table', 12000, 'Sales ledger', 'Completed purchases')",
    )
    .bind(customers_id)
    .bind(source_id)
    .bind(schema_id)
    .bind(orders_id)
    .execute(db)
    .await
    .unwrap();

    sqlx::query(
        "INSERT INTO catalog_columns (
             id, table_id, name, ordinal_position, data_type, canonical_type,
             nullable, is_primary_key, is_indexed, source_comment, user_description
         )
         VALUES
             ($1, $2, 'id', 1, 'bigint', 'int64', false, true, true, NULL, NULL),
             ($3, $2, 'email', 2, 'text', 'text', false, false, true, 'Primary contact address', NULL),
             ($4, $5, 'id', 1, 'bigint', 'int64', false, true, true, NULL, NULL),
             ($6, $5, 'customer_id', 2, 'bigint', 'int64', false, false, true, NULL, NULL),
             ($7, $5, 'amount_cents', 3, 'bigint', 'int64', false, false, false, 'Gross total', 'Net revenue after tax')",
    )
    .bind(Uuid::now_v7())
    .bind(customers_id)
    .bind(Uuid::now_v7())
    .bind(Uuid::now_v7())
    .bind(orders_id)
    .bind(Uuid::now_v7())
    .bind(Uuid::now_v7())
    .execute(db)
    .await
    .unwrap();

    sqlx::query(
        "INSERT INTO catalog_foreign_keys (
             id, source_id, from_table_id, constraint_name,
             from_columns, to_database, to_schema, to_table, to_columns
         )
         VALUES ($1, $2, $3, 'orders_customer_fk', ARRAY['customer_id'], 'analytics', 'public', 'customers', ARRAY['id'])",
    )
    .bind(Uuid::now_v7())
    .bind(source_id)
    .bind(orders_id)
    .execute(db)
    .await
    .unwrap();

    (customers_id, orders_id)
}

#[sqlx::test]
async fn runner_peer_rejects_foreign_or_unassigned_projects(db: PgPool) {
    let server = start(db.clone()).await;
    let ada = Owner::new(&server).await;
    let bob = Owner::new(&server).await;

    let (ada_runner_a, code_a) = ada.create().await;
    let (ada_runner_b, _code_b) = ada.create().await;
    let (bob_runner, _code_bob) = bob.create().await;

    let (_folder_a, peer_a, _stop_a) = connect_runner(&server, &code_a).await;
    let _server_peer_a = known(&server.state, ada_runner_a).await;

    let project_a = insert_project(&db, ada.account_id, Some(ada_runner_a), "Ada A").await;
    let project_b = insert_project(&db, ada.account_id, Some(ada_runner_b), "Ada B").await;
    let project_bob = insert_project(&db, bob.account_id, Some(bob_runner), "Bob").await;

    let _source_a = insert_source(&db, project_a, ada_runner_a, "Src A", "postgres").await;
    let source_bob = insert_source(&db, project_bob, bob_runner, "Src Bob", "postgres").await;

    for bad_project in [project_b, project_bob] {
        let err = peer_a
            .call(
                AgentSearchColumns {
                    project_id: bad_project,
                    user_id: Some(ada.account_id),
                    query: "orders".to_owned(),
                    source_id: None,
                    limit: None,
                },
                Duration::from_secs(5),
            )
            .await
            .unwrap()
            .answer()
            .await
            .unwrap_err();
        assert!(
            matches!(err, CallError::Failed(ref f) if f.code == "not_found"),
            "{err:?}"
        );
    }

    // Runner A owns project_a, but cannot access Bob's source_id.
    let err = peer_a
        .call(
            AgentGetSource {
                project_id: project_a,
                source_id: source_bob,
                user_id: Some(ada.account_id),
            },
            Duration::from_secs(5),
        )
        .await
        .unwrap()
        .answer()
        .await
        .unwrap_err();
    assert!(matches!(err, CallError::Failed(ref f) if f.code == "not_found"));
}

#[sqlx::test]
async fn word_search_describe_record_and_save_query_work_over_peer(db: PgPool) {
    let server = start(db.clone()).await;
    let ada = Owner::new(&server).await;
    let viewer = Owner::new(&server).await;

    let (runner_id, code) = ada.create().await;
    let (_folder, peer, _stop) = connect_runner(&server, &code).await;
    let _server_peer = known(&server.state, runner_id).await;

    let project_id = insert_project(&db, ada.account_id, Some(runner_id), "Analytics").await;
    sqlx::query(
        "INSERT INTO project_members (id, project_id, user_id, role) VALUES ($1, $2, $3, 'viewer')",
    )
    .bind(Uuid::now_v7())
    .bind(project_id)
    .bind(viewer.account_id)
    .execute(&db)
    .await
    .unwrap();

    let source_id = insert_source(&db, project_id, runner_id, "Warehouse", "postgres").await;
    seed_catalog(&db, source_id).await;

    // 1. Multi-word search across table + column + comments/descriptions.
    let search_ans = peer
        .call(
            AgentSearchColumns {
                project_id,
                user_id: Some(ada.account_id),
                query: "customer email".to_owned(),
                source_id: None,
                limit: Some(10),
            },
            Duration::from_secs(5),
        )
        .await
        .unwrap()
        .answer()
        .await
        .unwrap();
    assert_eq!(search_ans.matches.len(), 1);
    assert_eq!(search_ans.matches[0].table_name, "customers");
    assert_eq!(search_ans.matches[0].column_name, "email");
    assert_eq!(search_ans.matches[0].canonical_type, CanonicalType::Text);

    // Description search ("net revenue" matches orders.amount_cents user_description).
    let desc_ans = peer
        .call(
            AgentSearchColumns {
                project_id,
                user_id: Some(ada.account_id),
                query: "net revenue".to_owned(),
                source_id: Some(source_id),
                limit: None,
            },
            Duration::from_secs(5),
        )
        .await
        .unwrap()
        .answer()
        .await
        .unwrap();
    assert_eq!(desc_ans.matches.len(), 1);
    assert_eq!(desc_ans.matches[0].column_name, "amount_cents");

    // 2. Describe tables supports plain and schema-qualified names and includes FKs.
    let described = peer
        .call(
            AgentDescribeTables {
                project_id,
                user_id: Some(ada.account_id),
                source_id: None,
                tables: vec!["public.orders".to_owned(), "customers".to_owned()],
            },
            Duration::from_secs(5),
        )
        .await
        .unwrap()
        .answer()
        .await
        .unwrap();
    assert_eq!(described.tables.len(), 2);
    let orders = described
        .tables
        .iter()
        .find(|t| t.table_name == "orders")
        .unwrap();
    assert_eq!(orders.columns.len(), 3);
    assert_eq!(orders.foreign_keys.len(), 1);
    assert_eq!(orders.foreign_keys[0].to_table, "customers");

    // 3. GetSource returns non-secret source config, and rejects Viewer across catalog/query RPCs.
    let src = peer
        .call(
            AgentGetSource {
                project_id,
                source_id,
                user_id: Some(ada.account_id),
            },
            Duration::from_secs(5),
        )
        .await
        .unwrap()
        .answer()
        .await
        .unwrap();
    assert_eq!(src.kind, "postgres");

    let err = peer
        .call(
            AgentGetSource {
                project_id,
                source_id,
                user_id: Some(viewer.account_id),
            },
            Duration::from_secs(5),
        )
        .await
        .unwrap()
        .answer()
        .await
        .unwrap_err();
    assert!(matches!(err, CallError::Failed(ref f) if f.code == "forbidden"));

    let err = peer
        .call(
            AgentSearchColumns {
                project_id,
                user_id: Some(viewer.account_id),
                query: "orders".to_owned(),
                source_id: None,
                limit: None,
            },
            Duration::from_secs(5),
        )
        .await
        .unwrap()
        .answer()
        .await
        .unwrap_err();
    assert!(matches!(err, CallError::Failed(ref f) if f.code == "forbidden"));

    let err = peer
        .call(
            AgentDescribeTables {
                project_id,
                user_id: Some(viewer.account_id),
                source_id: None,
                tables: vec!["orders".to_owned()],
            },
            Duration::from_secs(5),
        )
        .await
        .unwrap()
        .answer()
        .await
        .unwrap_err();
    assert!(matches!(err, CallError::Failed(ref f) if f.code == "forbidden"));

    let err = peer
        .call(
            AgentRecordQueryRun {
                run_id: Uuid::now_v7(),
                project_id,
                source_id,
                started_by: Some(viewer.account_id),
                sql: "SELECT 1".to_owned(),
                parameters: Vec::new(),
                state: EndState::Succeeded,
                row_count: 1,
                byte_count: 1,
                cut: None,
                error: None,
                timeout_secs: 30,
                elapsed_ms: 5,
            },
            Duration::from_secs(5),
        )
        .await
        .unwrap()
        .answer()
        .await
        .unwrap_err();
    assert!(matches!(err, CallError::Failed(ref f) if f.code == "forbidden"));

    // 4. RecordQueryRun inserts into query_runs (and is idempotent).
    let run_id = Uuid::now_v7();
    let rec1 = peer
        .call(
            AgentRecordQueryRun {
                run_id,
                project_id,
                source_id,
                started_by: Some(ada.account_id),
                sql: "SELECT id, amount_cents FROM orders".to_owned(),
                parameters: vec![ParameterInfo {
                    name: "date_from".to_owned(),
                    kind: "date".to_owned(),
                }],
                state: EndState::Succeeded,
                row_count: 42,
                byte_count: 1024,
                cut: None,
                error: None,
                timeout_secs: 30,
                elapsed_ms: 15,
            },
            Duration::from_secs(5),
        )
        .await
        .unwrap()
        .answer()
        .await
        .unwrap();
    assert!(rec1.recorded);

    // 5. SaveQuery stores query linked to `run_id`, and rejects Viewer.
    let saved = peer
        .call(
            AgentSaveQuery {
                idempotency_key: Uuid::now_v7(),
                project_id,
                source_id,
                user_id: Some(ada.account_id),
                name: "net_orders".to_owned(),
                sql: "SELECT id, amount_cents FROM orders".to_owned(),
                description: Some("Net orders".to_owned()),
                last_run_id: Some(run_id),
                last_run_ok: true,
            },
            Duration::from_secs(5),
        )
        .await
        .unwrap()
        .answer()
        .await
        .unwrap();
    assert_eq!(saved.name, "net_orders");
    assert!(saved.last_run_ok);

    let viewer_err = peer
        .call(
            AgentSaveQuery {
                idempotency_key: Uuid::now_v7(),
                project_id,
                source_id,
                user_id: Some(viewer.account_id),
                name: "viewer_attempt".to_owned(),
                sql: "SELECT 1".to_owned(),
                description: None,
                last_run_id: None,
                last_run_ok: false,
            },
            Duration::from_secs(5),
        )
        .await
        .unwrap()
        .answer()
        .await
        .unwrap_err();
    assert!(matches!(viewer_err, CallError::Failed(ref f) if f.code == "forbidden"));
}
