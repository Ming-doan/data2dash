mod runner_support;
mod support;

use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use axum::{
    Router,
    body::Body,
    http::{Method, Request, StatusCode, header},
};
use data2dash_protocol::{
    Bytes, Failure, Handlers, Incoming,
    queries::{
        CancelAnswer, CancelQuery, EndState, MAX_PARAM_VALUE_BYTES, ParameterInfo, ReadRows,
        RowsPage, RunEnd, RunError, RunEvent, RunQuery,
    },
    sources::{
        CheckSourceConfig, CheckSourceConfigAnswer, DeleteSourceSecret, DeleteSourceSecretAnswer,
    },
};
use data2dash_server::{
    app,
    features::queries::{
        FinishQueryRun, NewQueryRun, ParameterInfoDto, QueryRun, QueryRunState,
        fail_interrupted_runs, find_run, finish_run, insert_run, list_runs, mark_run_running,
        trim_project_runs,
    },
};
use futures_util::StreamExt;
use runner_support::{
    PATIENCE, TestServer,
    browser::{self, next_event},
    connect, identity, known, start_on, test_runners,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::{sync::Notify, time::timeout};
use uuid::Uuid;

async fn seed_project_and_source(db: &PgPool) -> (Uuid, Uuid, Uuid, Uuid) {
    let user_token = Uuid::now_v7().to_string();
    let user_id = support::accounts::sign_in(db, &user_token).await;
    sqlx::query("UPDATE users SET display_name = 'Ada Lovelace' WHERE id = $1")
        .bind(user_id)
        .execute(db)
        .await
        .unwrap();

    let runner_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO runners (
             id, account_id, name, pairing_code_hash, pairing_expires_at, paired_at,
             signing_key, sealing_key, sealing_key_signature
         )
         VALUES ($1, $2, 'Test Runner', $3, now() + interval '1 hour', now(), $4, $5, $6)",
    )
    .bind(runner_id)
    .bind(user_id)
    .bind(Uuid::now_v7().as_bytes().repeat(2))
    .bind(vec![1_u8; 32])
    .bind(vec![2_u8; 32])
    .bind(vec![3_u8; 64])
    .execute(db)
    .await
    .unwrap();

    let project_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO projects (id, owner_id, name, gradient_seed, runner_id)
         VALUES ($1, $2, 'Query Log Project', '0123456789abcdef0123456789abcdef', $3)",
    )
    .bind(project_id)
    .bind(user_id)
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
    .bind(user_id)
    .execute(db)
    .await
    .unwrap();

    let source_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO sources (id, project_id, runner_id, name, kind)
         VALUES ($1, $2, $3, 'Analytics DB', 'postgres')",
    )
    .bind(source_id)
    .bind(project_id)
    .bind(runner_id)
    .execute(db)
    .await
    .unwrap();

    (user_id, runner_id, project_id, source_id)
}

#[sqlx::test]
async fn open_runs_fail_at_server_start_and_ends_never_change(db: PgPool) {
    let (user_id, runner_id, project_id, source_id) = seed_project_and_source(&db).await;

    let waiting_id = Uuid::now_v7();
    insert_run(
        &db,
        NewQueryRun {
            id: waiting_id,
            project_id,
            source_id,
            runner_id,
            started_by: user_id,
            sql: "SELECT 1",
            timeout_secs: 30,
        },
    )
    .await
    .unwrap();

    let running_id = Uuid::now_v7();
    insert_run(
        &db,
        NewQueryRun {
            id: running_id,
            project_id,
            source_id,
            runner_id,
            started_by: user_id,
            sql: "SELECT 2",
            timeout_secs: 30,
        },
    )
    .await
    .unwrap();
    assert!(mark_run_running(&db, running_id).await.unwrap());
    // Repeated transition from waiting->running is a no-op once already running.
    assert!(!mark_run_running(&db, running_id).await.unwrap());

    let done_id = Uuid::now_v7();
    insert_run(
        &db,
        NewQueryRun {
            id: done_id,
            project_id,
            source_id,
            runner_id,
            started_by: user_id,
            sql: "SELECT 3",
            timeout_secs: 30,
        },
    )
    .await
    .unwrap();
    let params = vec![ParameterInfoDto {
        name: "day".to_owned(),
        kind: "date".to_owned(),
    }];
    assert!(
        finish_run(
            &db,
            FinishQueryRun {
                id: done_id,
                project_id,
                state: QueryRunState::Succeeded,
                row_count: 5,
                byte_count: 120,
                cut: None,
                parameters: &params,
                error_code: None,
                error_message: None,
                error_line: None,
                error_column: None,
                elapsed_ms: Some(15),
            }
        )
        .await
        .unwrap()
    );

    // Guarded end never changes again.
    assert!(
        !finish_run(
            &db,
            FinishQueryRun {
                id: done_id,
                project_id,
                state: QueryRunState::Cancelled,
                row_count: 0,
                byte_count: 0,
                cut: None,
                parameters: &[],
                error_code: Some("cancelled"),
                error_message: Some("too late"),
                error_line: None,
                error_column: None,
                elapsed_ms: Some(99),
            }
        )
        .await
        .unwrap()
    );

    // Simulate server restart.
    fail_interrupted_runs(&db).await.unwrap();

    for open_id in [waiting_id, running_id] {
        let row = find_run(&db, project_id, open_id).await.unwrap().unwrap();
        let run = QueryRun::from_row(row, None, None);
        assert_eq!(run.state, QueryRunState::Failed);
        assert_eq!(run.error.as_ref().unwrap().code, "server_restarted");
        assert!(run.finished_at.is_some());
        assert!(run.rows_expire_at.is_none());
    }

    let done_row = find_run(&db, project_id, done_id).await.unwrap().unwrap();
    let done = QueryRun::from_row(done_row, None, None);
    assert_eq!(done.state, QueryRunState::Succeeded);
    assert_eq!(done.row_count, 5);
    assert_eq!(done.parameters, params);
    assert!(done.rows_expire_at.is_some());

    // DB check constraint rejects open state with finished_at or end state without finished_at.
    let bad_end = sqlx::query("UPDATE query_runs SET finished_at = NULL WHERE id = $1")
        .bind(done_id)
        .execute(&db)
        .await;
    assert!(bad_end.is_err());

    let bad_open = sqlx::query(
        "INSERT INTO query_runs (id, project_id, sql, state, timeout_secs, finished_at)
         VALUES ($1, $2, 'SELECT 1', 'running', 30, now())",
    )
    .bind(Uuid::now_v7())
    .bind(project_id)
    .execute(&db)
    .await;
    assert!(bad_open.is_err());
}

#[sqlx::test]
async fn query_run_log_trims_by_count_and_age_and_keeps_runs_after_user_deleted(db: PgPool) {
    let (user_id, runner_id, project_id, source_id) = seed_project_and_source(&db).await;

    // Insert 1,005 finished runs for the project in monotonic UUIDv7 order.
    let mut ids = Vec::with_capacity(1005);
    for _ in 0..1005 {
        ids.push(Uuid::now_v7());
    }
    sqlx::query(
        "INSERT INTO query_runs (
             id, project_id, source_id, runner_id, started_by, sql, state, timeout_secs, finished_at
         )
         SELECT id, $2, $3, $4, $5, 'SELECT 1', 'succeeded', 30, now()
         FROM UNNEST($1::uuid[]) AS id",
    )
    .bind(&ids)
    .bind(project_id)
    .bind(source_id)
    .bind(runner_id)
    .bind(user_id)
    .execute(&db)
    .await
    .unwrap();

    trim_project_runs(&db, project_id).await.unwrap();

    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM query_runs WHERE project_id = $1")
        .bind(project_id)
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(count, 1000);
    // Oldest 5 are gone, newest 1,000 remain.
    assert!(find_run(&db, project_id, ids[4]).await.unwrap().is_none());
    assert!(find_run(&db, project_id, ids[5]).await.unwrap().is_some());

    // Mark one surviving run as older than 30 days and verify it is trimmed by age.
    let aged_id = ids[10];
    sqlx::query("UPDATE query_runs SET created_at = now() - interval '31 days' WHERE id = $1")
        .bind(aged_id)
        .execute(&db)
        .await
        .unwrap();
    trim_project_runs(&db, project_id).await.unwrap();
    assert!(find_run(&db, project_id, aged_id).await.unwrap().is_none());

    // Deleting a non-owner starter leaves the run in the log with `started_by = None`.
    let member_token = Uuid::now_v7().to_string();
    let member_id = support::accounts::sign_in(&db, &member_token).await;
    sqlx::query("UPDATE users SET display_name = 'Grace Hopper' WHERE id = $1")
        .bind(member_id)
        .execute(&db)
        .await
        .unwrap();

    let member_run_id = Uuid::now_v7();
    insert_run(
        &db,
        NewQueryRun {
            id: member_run_id,
            project_id,
            source_id,
            runner_id,
            started_by: member_id,
            sql: "SELECT 42",
            timeout_secs: 30,
        },
    )
    .await
    .unwrap();
    let before_delete = QueryRun::from_row(
        find_run(&db, project_id, member_run_id)
            .await
            .unwrap()
            .unwrap(),
        None,
        None,
    );
    assert_eq!(
        before_delete.started_by.as_ref().unwrap().name.as_deref(),
        Some("Grace Hopper")
    );

    sqlx::query("DELETE FROM users WHERE id = $1")
        .bind(member_id)
        .execute(&db)
        .await
        .unwrap();

    let after_delete = QueryRun::from_row(
        find_run(&db, project_id, member_run_id)
            .await
            .unwrap()
            .unwrap(),
        None,
        None,
    );
    assert!(after_delete.started_by.is_none());
    assert_eq!(after_delete.sql, "SELECT 42");

    // Listing keeps newest first and truncates SQL to 500 characters.
    let long_id = Uuid::now_v7();
    let long_sql = "SELECT '".to_owned() + &"a".repeat(600) + "'";
    insert_run(
        &db,
        NewQueryRun {
            id: long_id,
            project_id,
            source_id,
            runner_id,
            started_by: user_id,
            sql: &long_sql,
            timeout_secs: 30,
        },
    )
    .await
    .unwrap();
    let listed = list_runs(&db, project_id, None, None, None, 2)
        .await
        .unwrap();
    assert_eq!(listed.len(), 2);
    assert_eq!(listed[0].id, long_id);
    assert_eq!(listed[0].sql.chars().count(), 500);
    assert_eq!(listed[1].id, member_run_id);
}

struct ApiCaller {
    token: String,
    app: Router,
    origin: String,
    peer: String,
}

impl ApiCaller {
    async fn new(server: &TestServer, peer: &str) -> (Uuid, Self) {
        let token = Uuid::now_v7().to_string();
        let user_id = support::accounts::sign_in(&server.state.db, &token).await;
        (
            user_id,
            Self {
                token,
                app: app::router(server.state.clone()),
                origin: server.state.config.public_origin.clone(),
                peer: peer.to_owned(),
            },
        )
    }

    async fn req(&self, method: Method, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let mut builder = Request::builder()
            .method(method)
            .uri(path)
            .header(header::ORIGIN, &self.origin)
            .header(header::COOKIE, support::accounts::cookie(&self.token));
        let body = match body {
            Some(v) => {
                builder = builder.header(header::CONTENT_TYPE, "application/json");
                Body::from(v.to_string())
            }
            None => Body::empty(),
        };
        let res = support::send(&self.app, &self.peer, builder.body(body).unwrap()).await;
        let status = res.status();
        let text = support::text(res).await;
        let json = if text.is_empty() {
            Value::Null
        } else {
            serde_json::from_str(&text).unwrap_or(Value::String(text))
        };
        (status, json)
    }
}

async fn seed_paired_project_and_source(
    db: &PgPool,
    owner_id: Uuid,
    runner_id: Uuid,
    name: &str,
) -> (Uuid, Uuid) {
    sqlx::query(
        "INSERT INTO runners (
             id, account_id, name, pairing_code_hash, pairing_expires_at, paired_at,
             signing_key, sealing_key, sealing_key_signature
         )
         VALUES ($1, $2, 'Runner', $3, now() + interval '1 hour', now(), $4, $5, $6)
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(runner_id)
    .bind(owner_id)
    .bind(Uuid::now_v7().as_bytes().repeat(2))
    .bind(vec![1_u8; 32])
    .bind(vec![2_u8; 32])
    .bind(vec![3_u8; 64])
    .execute(db)
    .await
    .unwrap();

    let project_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO projects (id, owner_id, name, gradient_seed, runner_id)
         VALUES ($1, $2, $3, '0123456789abcdef0123456789abcdef', $4)",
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

    let source_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO sources (id, project_id, runner_id, name, kind)
         VALUES ($1, $2, $3, 'Main DB', 'postgres')",
    )
    .bind(source_id)
    .bind(project_id)
    .bind(runner_id)
    .execute(db)
    .await
    .unwrap();

    (project_id, source_id)
}

async fn add_member(db: &PgPool, project_id: Uuid, user_id: Uuid, role: &str) {
    sqlx::query(
        "INSERT INTO project_members (id, project_id, user_id, role)
         VALUES ($1, $2, $3, $4)",
    )
    .bind(Uuid::now_v7())
    .bind(project_id)
    .bind(user_id)
    .bind(role)
    .execute(db)
    .await
    .unwrap();
}

async fn wait_for_run_state(
    caller: &ApiCaller,
    project_id: Uuid,
    run_id: Uuid,
    want: &str,
) -> Value {
    let deadline = tokio::time::Instant::now() + PATIENCE;
    loop {
        let (status, body) = caller
            .req(
                Method::GET,
                &format!("/api/v1/projects/{project_id}/query-runs/{run_id}"),
                None,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        if body["state"] == want {
            return body;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for state {want}, last={body}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[sqlx::test]
async fn routes_enforce_rights_cancel_ownership_and_cross_project_isolation(db: PgPool) {
    let server = start_on(db.clone(), test_runners(), Router::new()).await;
    let id = identity();
    let (owner_id, owner) = ApiCaller::new(&server, "198.51.100.1").await;
    let (editor_id, editor) = ApiCaller::new(&server, "198.51.100.2").await;
    let (viewer_id, viewer) = ApiCaller::new(&server, "198.51.100.3").await;
    let (_stranger_id, stranger) = ApiCaller::new(&server, "198.51.100.4").await;

    let (project_a, source_a) =
        seed_paired_project_and_source(&db, owner_id, id.runner_id, "Project A").await;
    add_member(&db, project_a, editor_id, "editor").await;
    add_member(&db, project_a, viewer_id, "viewer").await;

    let (project_b, source_b) =
        seed_paired_project_and_source(&db, owner_id, id.runner_id, "Project B").await;

    let (gate_tx, gate_rx) = tokio::sync::watch::channel(false);
    let run_cancel = tokio_util::sync::CancellationToken::new();
    let run_cancel_exec = run_cancel.clone();
    let run_cancel_rpc = run_cancel.clone();
    let handlers = Handlers::new()
        .on(move |_req: RunQuery, incoming: Incoming<RunQuery>| {
            let mut gate = gate_rx.clone();
            let run_cancel = run_cancel_exec.clone();
            async move {
                while let Some(_chunk) = incoming.receive().await? {}
                incoming.emit(&RunEvent::Running).await?;
                tokio::select! {
                    () = incoming.stop().cancelled() => {
                        Ok(RunEnd {
                            state: EndState::Cancelled,
                            rows: 0,
                            bytes: 0,
                            elapsed_ms: 5,
                            cut: None,
                            parameters: Vec::new(),
                            error: None,
                        })
                    }
                    () = run_cancel.cancelled() => {
                        Ok(RunEnd {
                            state: EndState::Cancelled,
                            rows: 0,
                            bytes: 0,
                            elapsed_ms: 5,
                            cut: None,
                            parameters: Vec::new(),
                            error: None,
                        })
                    }
                    _ = gate.wait_for(|&v| v) => {
                        Ok(RunEnd {
                            state: EndState::Succeeded,
                            rows: 1,
                            bytes: 4,
                            elapsed_ms: 10,
                            cut: None,
                            parameters: Vec::new(),
                            error: None,
                        })
                    }
                }
            }
        })
        .on(move |_req: CancelQuery, _| {
            let run_cancel = run_cancel_rpc.clone();
            async move {
                run_cancel.cancel();
                Ok::<CancelAnswer, Failure>(CancelAnswer { found: true })
            }
        });
    let _runner = connect(server.address, id, handlers).await;
    known(&server.state, id.runner_id).await;

    // Source of another project gives 404 without creating a log row.
    let (status, body) = owner
        .req(
            Method::POST,
            &format!("/api/v1/projects/{project_a}/query-runs"),
            Some(json!({ "source_id": source_b, "sql": "SELECT 1" })),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");

    // Open browser sockets for owner, editor, viewer, stranger.
    let mut owner_ws = browser::open_as(&server, &owner.token).await;
    let mut editor_ws = browser::open_as(&server, &editor.token).await;
    let mut viewer_ws = browser::open_as(&server, &viewer.token).await;
    let mut stranger_ws = browser::open_as(&server, &stranger.token).await;

    // Owner starts a run that completes once notified.
    let (status, owner_run) = owner
        .req(
            Method::POST,
            &format!("/api/v1/projects/{project_a}/query-runs"),
            Some(json!({ "source_id": source_a, "sql": "SELECT 'secret-sql-marker'" })),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{owner_run}");
    let owner_run_id: Uuid = owner_run["id"].as_str().unwrap().parse().unwrap();

    // Viewer gets 403 and Stranger gets 404 on start, list, get, cancel.
    for (caller, want_status) in [
        (&viewer, StatusCode::FORBIDDEN),
        (&stranger, StatusCode::NOT_FOUND),
    ] {
        let (st, _) = caller
            .req(
                Method::POST,
                &format!("/api/v1/projects/{project_a}/query-runs"),
                Some(json!({ "source_id": source_a, "sql": "SELECT 1" })),
            )
            .await;
        assert_eq!(st, want_status);
        let (st, _) = caller
            .req(
                Method::GET,
                &format!("/api/v1/projects/{project_a}/query-runs"),
                None,
            )
            .await;
        assert_eq!(st, want_status);
        let (st, _) = caller
            .req(
                Method::GET,
                &format!("/api/v1/projects/{project_a}/query-runs/{owner_run_id}"),
                None,
            )
            .await;
        assert_eq!(st, want_status);
        let (st, _) = caller
            .req(
                Method::POST,
                &format!("/api/v1/projects/{project_a}/query-runs/{owner_run_id}/cancel"),
                None,
            )
            .await;
        assert_eq!(st, want_status);
    }

    // Cross-project access to owner_run_id via project_b gives 404.
    let (st, _) = owner
        .req(
            Method::GET,
            &format!("/api/v1/projects/{project_b}/query-runs/{owner_run_id}"),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = owner
        .req(
            Method::POST,
            &format!("/api/v1/projects/{project_b}/query-runs/{owner_run_id}/cancel"),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // Editor can view owner's run, but cancelling owner's run gives 403.
    let (st, _) = editor
        .req(
            Method::GET,
            &format!("/api/v1/projects/{project_a}/query-runs/{owner_run_id}"),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let (st, body) = editor
        .req(
            Method::POST,
            &format!("/api/v1/projects/{project_a}/query-runs/{owner_run_id}/cancel"),
            None,
        )
        .await;
    assert_eq!(
        (st, body["code"].as_str()),
        (StatusCode::FORBIDDEN, Some("forbidden"))
    );

    // Let owner's run succeed.
    wait_for_run_state(&owner, project_a, owner_run_id, "running").await;
    let _ = gate_tx.send(true);
    let done = wait_for_run_state(&owner, project_a, owner_run_id, "succeeded").await;
    assert_eq!(done["row_count"], 1);
    let _ = gate_tx.send(false);

    // Live events reached owner & editor without SQL, never viewer or stranger.
    let ev_owner = next_event(&mut owner_ws).await;
    assert_eq!(ev_owner["type"], "query_run_changed");
    assert!(!ev_owner.to_string().contains("secret-sql-marker"));
    let ev_editor = next_event(&mut editor_ws).await;
    assert_eq!(ev_editor["type"], "query_run_changed");
    assert!(
        timeout(Duration::from_millis(100), viewer_ws.next())
            .await
            .is_err()
    );
    assert!(
        timeout(Duration::from_millis(100), stranger_ws.next())
            .await
            .is_err()
    );

    // Cancelling a finished run returns 200 with that run.
    let (st, finished_cancel) = owner
        .req(
            Method::POST,
            &format!("/api/v1/projects/{project_a}/query-runs/{owner_run_id}/cancel"),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(finished_cancel["state"], "succeeded");

    // Editor starts a run, and owner can cancel it (returns 202, ends cancelled).
    let (st, ed_run) = editor
        .req(
            Method::POST,
            &format!("/api/v1/projects/{project_a}/query-runs"),
            Some(json!({ "source_id": source_a, "sql": "SELECT 2" })),
        )
        .await;
    assert_eq!(st, StatusCode::ACCEPTED);
    let ed_run_id: Uuid = ed_run["id"].as_str().unwrap().parse().unwrap();
    wait_for_run_state(&editor, project_a, ed_run_id, "running").await;

    let (st, _) = owner
        .req(
            Method::POST,
            &format!("/api/v1/projects/{project_a}/query-runs/{ed_run_id}/cancel"),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::ACCEPTED);
    wait_for_run_state(&editor, project_a, ed_run_id, "cancelled").await;

    // `mine=true` filters to caller's runs.
    let (st, mine_list) = editor
        .req(
            Method::GET,
            &format!("/api/v1/projects/{project_a}/query-runs?mine=true"),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(mine_list["runs"].as_array().unwrap().len(), 1);
    assert_eq!(mine_list["runs"][0]["id"], ed_run_id.to_string());
}

#[sqlx::test]
async fn runner_offline_outdated_broken_connection_41st_run_and_rate_limit(db: PgPool) {
    let server = start_on(db.clone(), test_runners(), Router::new()).await;
    let id = identity();
    let (owner_id, owner) = ApiCaller::new(&server, "198.51.100.10").await;
    let (project_id, source_id) =
        seed_paired_project_and_source(&db, owner_id, id.runner_id, "Limits Project").await;

    // 1. Offline runner -> 503 runner_offline, no row created.
    let (st, body) = owner
        .req(
            Method::POST,
            &format!("/api/v1/projects/{project_id}/query-runs"),
            Some(json!({ "source_id": source_id, "sql": "SELECT 1" })),
        )
        .await;
    assert_eq!(
        (st, body["code"].as_str()),
        (StatusCode::SERVICE_UNAVAILABLE, Some("runner_offline"))
    );
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM query_runs WHERE project_id = $1")
        .bind(project_id)
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(count, 0);

    // 2. Outdated runner (no queries.run handler -> unknown_kind) -> failed with runner_outdated.
    let runner_outdated = connect(server.address, id, Handlers::new()).await;
    known(&server.state, id.runner_id).await;

    let (st, body) = owner
        .req(
            Method::POST,
            &format!("/api/v1/projects/{project_id}/query-runs"),
            Some(json!({ "source_id": source_id, "sql": "SELECT 1" })),
        )
        .await;
    assert_eq!(st, StatusCode::ACCEPTED);
    let outdated_id: Uuid = body["id"].as_str().unwrap().parse().unwrap();
    let outdated_run = wait_for_run_state(&owner, project_id, outdated_id, "failed").await;
    assert_eq!(outdated_run["error"]["code"], "runner_outdated");
    drop(runner_outdated);

    // Wait for server to notice runner disconnect.
    let deadline = tokio::time::Instant::now() + PATIENCE;
    while server.state.runners.get(id.runner_id).is_some() {
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // 3. Broken connection during run -> failed with runner_offline.
    let stopped_on_runner = Arc::new(AtomicUsize::new(0));
    let stopped_clone = stopped_on_runner.clone();
    let handlers = Handlers::new().on(move |_req: RunQuery, incoming: Incoming<RunQuery>| {
        let stopped = stopped_clone.clone();
        async move {
            while let Some(_chunk) = incoming.receive().await? {}
            incoming.emit(&RunEvent::Running).await?;
            incoming.stop().cancelled().await;
            stopped.fetch_add(1, Ordering::Relaxed);
            Ok(RunEnd {
                state: EndState::Cancelled,
                rows: 0,
                bytes: 0,
                elapsed_ms: 1,
                cut: None,
                parameters: Vec::new(),
                error: None,
            })
        }
    });
    let runner = connect(server.address, id, handlers).await;
    known(&server.state, id.runner_id).await;

    let (st, body) = owner
        .req(
            Method::POST,
            &format!("/api/v1/projects/{project_id}/query-runs"),
            Some(json!({ "source_id": source_id, "sql": "SELECT 1" })),
        )
        .await;
    assert_eq!(st, StatusCode::ACCEPTED);
    let broken_id: Uuid = body["id"].as_str().unwrap().parse().unwrap();
    wait_for_run_state(&owner, project_id, broken_id, "running").await;

    drop(runner);
    let broken_run = wait_for_run_state(&owner, project_id, broken_id, "failed").await;
    assert_eq!(broken_run["error"]["code"], "runner_offline");

    // 4. 41st open run on one runner -> 429 too_many_queries without a DB row.
    // Use different client peers so the 30/min per-IP rate limit is not hit before 40.
    let gate = Arc::new(Notify::new());
    let gate_run = gate.clone();
    let hold_handlers = Handlers::new().on(move |_req: RunQuery, incoming: Incoming<RunQuery>| {
        let gate = gate_run.clone();
        async move {
            while let Some(_chunk) = incoming.receive().await? {}
            incoming.emit(&RunEvent::Running).await?;
            tokio::select! {
                () = incoming.stop().cancelled() => {}
                () = gate.notified() => {}
            }
            Ok(RunEnd {
                state: EndState::Succeeded,
                rows: 0,
                bytes: 0,
                elapsed_ms: 1,
                cut: None,
                parameters: Vec::new(),
                error: None,
            })
        }
    });
    let _runner2 = connect(server.address, id, hold_handlers).await;
    known(&server.state, id.runner_id).await;

    for i in 0..40 {
        let mut caller = ApiCaller {
            token: owner.token.clone(),
            app: owner.app.clone(),
            origin: owner.origin.clone(),
            peer: format!("198.51.100.{}", 50 + i),
        };
        let (st, res) = caller
            .req(
                Method::POST,
                &format!("/api/v1/projects/{project_id}/query-runs"),
                Some(json!({ "source_id": source_id, "sql": "SELECT 1" })),
            )
            .await;
        assert_eq!(st, StatusCode::ACCEPTED, "run {i}: {res}");
        let _ = &mut caller;
    }

    let caller41 = ApiCaller {
        token: owner.token.clone(),
        app: owner.app.clone(),
        origin: owner.origin.clone(),
        peer: "198.51.100.99".to_owned(),
    };
    let (st, body) = caller41
        .req(
            Method::POST,
            &format!("/api/v1/projects/{project_id}/query-runs"),
            Some(json!({ "source_id": source_id, "sql": "SELECT 1" })),
        )
        .await;
    assert_eq!(
        (st, body["code"].as_str()),
        (StatusCode::TOO_MANY_REQUESTS, Some("too_many_queries"))
    );

    gate.notify_waiters();
    server.state.query_runs.cancel_runner(id.runner_id);

    // 5. Rate limit on POST /query-runs: 30/min per client IP (31st gets 429 rate_limited).
    let (_, rate_caller) = ApiCaller::new(&server, "198.51.100.200").await;
    add_member(
        &db,
        project_id,
        sqlx::query_scalar("SELECT id FROM users ORDER BY id DESC LIMIT 1")
            .fetch_one(&db)
            .await
            .unwrap(),
        "editor",
    )
    .await;
    for _ in 0..30 {
        let (st, _) = rate_caller
            .req(
                Method::POST,
                &format!("/api/v1/projects/{project_id}/query-runs"),
                Some(json!({ "source_id": source_id, "sql": "SELECT 1", "timeout_secs": 999 })),
            )
            .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }
    let (st, limited) = rate_caller
        .req(
            Method::POST,
            &format!("/api/v1/projects/{project_id}/query-runs"),
            Some(json!({ "source_id": source_id, "sql": "SELECT 1" })),
        )
        .await;
    assert_eq!(
        (st, limited["code"].as_str()),
        (StatusCode::TOO_MANY_REQUESTS, Some("rate_limited"))
    );
    // GET on the same path is not throttled by the POST rate limit.
    let (st, _) = rate_caller
        .req(
            Method::GET,
            &format!("/api/v1/projects/{project_id}/query-runs"),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
}

#[sqlx::test]
async fn rows_route_rejects_hostile_runner_allows_thousand_columns_and_caps_concurrency(
    db: PgPool,
) {
    let server = start_on(db.clone(), test_runners(), Router::new()).await;
    let id = identity();
    let (owner_id, owner) = ApiCaller::new(&server, "198.51.100.12").await;
    let (project_a, source_a) =
        seed_paired_project_and_source(&db, owner_id, id.runner_id, "Rows Project A").await;
    let (project_b, _source_b) =
        seed_paired_project_and_source(&db, owner_id, id.runner_id, "Rows Project B").await;

    let run_endless = Uuid::now_v7();
    let run_no_newline = Uuid::now_v7();
    let run_100mb = Uuid::now_v7();
    let run_bad_json = Uuid::now_v7();
    let run_too_many_rows = Uuid::now_v7();
    let run_bad_header = Uuid::now_v7();
    let run_wide = Uuid::now_v7();
    let run_expired = Uuid::now_v7();
    let run_slow = Uuid::now_v7();

    for run_id in [
        run_endless,
        run_no_newline,
        run_100mb,
        run_bad_json,
        run_too_many_rows,
        run_bad_header,
        run_wide,
        run_expired,
        run_slow,
    ] {
        sqlx::query(
            "INSERT INTO query_runs (
                 id, project_id, source_id, runner_id, started_by, sql, state, timeout_secs, finished_at
             )
             VALUES ($1, $2, $3, $4, $5, 'SELECT 1', 'succeeded', 30, now())",
        )
        .bind(run_id)
        .bind(project_a)
        .bind(source_a)
        .bind(id.runner_id)
        .bind(owner_id)
        .execute(&db)
        .await
        .unwrap();
    }

    let (slow_release_tx, slow_release_rx) = tokio::sync::watch::channel(false);
    let slow_entered = Arc::new(AtomicUsize::new(0));
    let slow_entered_handler = slow_entered.clone();

    let handlers = Handlers::new().on(move |req: ReadRows, incoming: Incoming<ReadRows>| {
        let mut slow_release = slow_release_rx.clone();
        let slow_entered = slow_entered_handler.clone();
        async move {
            let header = b"{\"columns\":[{\"name\":\"a\",\"data_type\":\"int4\",\"canonical_type\":\"int64\"}]}\n";
            if req.run_id == run_endless {
                incoming.send(Bytes::from_static(header)).await?;
                let piece = Bytes::from(vec![b'1'; 256 * 1024]);
                for _ in 0..100 {
                    if incoming.send(piece.clone()).await.is_err() {
                        break;
                    }
                }
                return Ok(RowsPage {
                    count: 1,
                    next_offset: None,
                    ready: 1,
                    complete: true,
                });
            }
            if req.run_id == run_no_newline {
                incoming.send(Bytes::from_static(header)).await?;
                incoming.send(Bytes::from_static(b"[1]")).await?;
                return Ok(RowsPage {
                    count: 1,
                    next_offset: None,
                    ready: 1,
                    complete: true,
                });
            }
            if req.run_id == run_100mb {
                incoming.send(Bytes::from_static(header)).await?;
                let mut line = Vec::with_capacity(256 * 1024);
                while line.len() + 4 < 256 * 1024 {
                    line.extend_from_slice(b"[1]\n");
                }
                let piece = Bytes::from(line);
                for _ in 0..400 {
                    if incoming.send(piece.clone()).await.is_err() {
                        break;
                    }
                }
                return Ok(RowsPage {
                    count: 1,
                    next_offset: None,
                    ready: 1,
                    complete: true,
                });
            }
            if req.run_id == run_bad_json {
                incoming.send(Bytes::from_static(header)).await?;
                incoming.send(Bytes::from_static(b"{\"not\":\"array\"}\n")).await?;
                return Ok(RowsPage {
                    count: 1,
                    next_offset: None,
                    ready: 1,
                    complete: true,
                });
            }
            if req.run_id == run_too_many_rows {
                incoming.send(Bytes::from_static(header)).await?;
                incoming.send(Bytes::from_static(b"[1]\n[2]\n[3]\n")).await?;
                return Ok(RowsPage {
                    count: 3,
                    next_offset: None,
                    ready: 3,
                    complete: true,
                });
            }
            if req.run_id == run_bad_header {
                incoming.send(Bytes::from_static(b"{\"bad\":1}\n[1]\n")).await?;
                return Ok(RowsPage {
                    count: 1,
                    next_offset: None,
                    ready: 1,
                    complete: true,
                });
            }
            if req.run_id == run_wide {
                let col_prefix = "very_long_column_name_".repeat(5);
                let cols: Vec<_> = (0..1_000)
                    .map(|i| {
                        json!({
                            "name": format!("{col_prefix}{i}"),
                            "data_type": "text",
                            "canonical_type": "text"
                        })
                    })
                    .collect();
                let mut hdr = serde_json::to_vec(&json!({ "columns": cols })).unwrap();
                hdr.push(b'\n');
                for chunk in hdr.chunks(128 * 1024) {
                    incoming.send(Bytes::copy_from_slice(chunk)).await?;
                }
                let mut row = String::from("[");
                for i in 0..1_000 {
                    if i > 0 {
                        row.push(',');
                    }
                    row.push_str("\"v\"");
                }
                row.push_str("]\n");
                incoming.send(Bytes::from(row)).await?;
                return Ok(RowsPage {
                    count: 1,
                    next_offset: None,
                    ready: 1,
                    complete: true,
                });
            }
            if req.run_id == run_expired {
                return Err(Failure::new("result_expired", "expired"));
            }
            if req.run_id == run_slow {
                slow_entered.fetch_add(1, Ordering::Relaxed);
                let _ = slow_release.wait_for(|&v| v).await;
                incoming.send(Bytes::from_static(header)).await?;
                incoming.send(Bytes::from_static(b"[1]\n")).await?;
                return Ok(RowsPage {
                    count: 1,
                    next_offset: None,
                    ready: 1,
                    complete: true,
                });
            }
            Err(Failure::new("result_not_found", "missing"))
        }
    });
    let runner = connect(server.address, id, handlers).await;
    known(&server.state, id.runner_id).await;

    // Cross-project run gives 404.
    let (st, _) = owner
        .req(
            Method::GET,
            &format!("/api/v1/projects/{project_b}/query-runs/{run_wide}/rows"),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // Hostile runner responses are rejected cleanly with 502 runner_error.
    for (run_id, query) in [
        (run_endless, ""),
        (run_no_newline, ""),
        (run_100mb, "?limit=500"),
        (run_bad_json, ""),
        (run_too_many_rows, "?limit=2"),
        (run_bad_header, ""),
    ] {
        let (st, body) = owner
            .req(
                Method::GET,
                &format!("/api/v1/projects/{project_a}/query-runs/{run_id}/rows{query}"),
                None,
            )
            .await;
        assert_eq!(
            (st, body["code"].as_str()),
            (StatusCode::BAD_GATEWAY, Some("runner_error")),
            "run_id={run_id}: {body}"
        );
    }

    // 1,000 columns with long names succeeds.
    let (st, wide) = owner
        .req(
            Method::GET,
            &format!("/api/v1/projects/{project_a}/query-runs/{run_wide}/rows"),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{wide}");
    assert_eq!(wide["columns"].as_array().unwrap().len(), 1_000);
    assert_eq!(wide["rows"].as_array().unwrap().len(), 1);
    assert_eq!(wide["complete"], true);

    // Expired result gives 410 result_expired.
    let (st, body) = owner
        .req(
            Method::GET,
            &format!("/api/v1/projects/{project_a}/query-runs/{run_expired}/rows"),
            None,
        )
        .await;
    assert_eq!(
        (st, body["code"].as_str()),
        (StatusCode::GONE, Some("result_expired"))
    );

    // 16 concurrent page reads are allowed; the 17th receives 503 overloaded.
    let mut in_flight = Vec::with_capacity(16);
    for i in 0..16 {
        let caller = ApiCaller {
            token: owner.token.clone(),
            app: owner.app.clone(),
            origin: owner.origin.clone(),
            peer: format!("198.51.100.{}", 120 + i),
        };
        let path = format!("/api/v1/projects/{project_a}/query-runs/{run_slow}/rows");
        in_flight.push(tokio::spawn(async move {
            caller.req(Method::GET, &path, None).await
        }));
    }
    let deadline = tokio::time::Instant::now() + PATIENCE;
    while slow_entered.load(Ordering::Relaxed) < 16 {
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    let caller17 = ApiCaller {
        token: owner.token.clone(),
        app: owner.app.clone(),
        origin: owner.origin.clone(),
        peer: "198.51.100.140".to_owned(),
    };
    let (st17, body17) = caller17
        .req(
            Method::GET,
            &format!("/api/v1/projects/{project_a}/query-runs/{run_slow}/rows"),
            None,
        )
        .await;
    assert_eq!(
        (st17, body17["code"].as_str()),
        (StatusCode::SERVICE_UNAVAILABLE, Some("overloaded"))
    );

    let _ = slow_release_tx.send(true);
    for task in in_flight {
        let (st, _) = task.await.unwrap();
        assert_eq!(st, StatusCode::OK);
    }

    // Runner offline gives 503 runner_offline on an old succeeded run.
    drop(runner);
    let deadline = tokio::time::Instant::now() + PATIENCE;
    while server.state.runners.get(id.runner_id).is_some() {
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let (st, body) = owner
        .req(
            Method::GET,
            &format!("/api/v1/projects/{project_a}/query-runs/{run_wide}/rows"),
            None,
        )
        .await;
    assert_eq!(
        (st, body["code"].as_str()),
        (StatusCode::SERVICE_UNAVAILABLE, Some("runner_offline"))
    );
}

#[sqlx::test]
async fn lost_rights_and_deleted_resources_cancel_open_runs_and_block_pages(db: PgPool) {
    let server = start_on(db.clone(), test_runners(), Router::new()).await;
    let id = identity();
    let (owner_id, owner) = ApiCaller::new(&server, "198.51.100.15").await;
    let (project_id, source_id) =
        seed_paired_project_and_source(&db, owner_id, id.runner_id, "Revocation Project").await;

    let active_tokens: Arc<Mutex<HashMap<Uuid, tokio_util::sync::CancellationToken>>> =
        Arc::new(Mutex::new(HashMap::new()));
    let cancelled_runs: Arc<Mutex<HashSet<Uuid>>> = Arc::new(Mutex::new(HashSet::new()));
    let cancelled_notify = Arc::new(Notify::new());

    let tokens_run = active_tokens.clone();
    let cancelled_run = cancelled_runs.clone();
    let notify_run = cancelled_notify.clone();
    let tokens_cancel = active_tokens.clone();

    let handlers = Handlers::new()
        .on(move |req: RunQuery, incoming: Incoming<RunQuery>| {
            let tokens = tokens_run.clone();
            let cancelled = cancelled_run.clone();
            let notify = notify_run.clone();
            async move {
                while let Some(_chunk) = incoming.receive().await? {}
                let token = tokio_util::sync::CancellationToken::new();
                tokens.lock().unwrap().insert(req.run_id, token.clone());
                incoming.emit(&RunEvent::Running).await?;
                tokio::select! {
                    () = incoming.stop().cancelled() => {}
                    () = token.cancelled() => {}
                }
                tokens.lock().unwrap().remove(&req.run_id);
                cancelled.lock().unwrap().insert(req.run_id);
                notify.notify_waiters();
                Ok(RunEnd {
                    state: EndState::Cancelled,
                    rows: 0,
                    bytes: 0,
                    elapsed_ms: 5,
                    cut: None,
                    parameters: Vec::new(),
                    error: None,
                })
            }
        })
        .on(move |req: CancelQuery, _| {
            let tokens = tokens_cancel.clone();
            async move {
                let token = tokens.lock().unwrap().get(&req.run_id).cloned();
                if let Some(t) = token {
                    t.cancel();
                    Ok::<CancelAnswer, Failure>(CancelAnswer { found: true })
                } else {
                    Ok(CancelAnswer { found: false })
                }
            }
        })
        .on(move |_req: CheckSourceConfig, _| async move {
            Ok::<CheckSourceConfigAnswer, Failure>(CheckSourceConfigAnswer {})
        })
        .on(move |_req: DeleteSourceSecret, _| async move {
            Ok::<DeleteSourceSecretAnswer, Failure>(DeleteSourceSecretAnswer { deleted: true })
        });

    let _runner = connect(server.address, id, handlers).await;
    known(&server.state, id.runner_id).await;

    let start_open = |caller: &ApiCaller, proj: Uuid, src: Uuid| {
        let token = caller.token.clone();
        let app = caller.app.clone();
        let origin = caller.origin.clone();
        let peer = caller.peer.clone();
        async move {
            let c = ApiCaller {
                token,
                app,
                origin,
                peer,
            };
            let (st, body) = c
                .req(
                    Method::POST,
                    &format!("/api/v1/projects/{proj}/query-runs"),
                    Some(json!({ "source_id": src, "sql": "SELECT 1" })),
                )
                .await;
            assert_eq!(st, StatusCode::ACCEPTED, "{body}");
            let run_id: Uuid = body["id"].as_str().unwrap().parse().unwrap();
            wait_for_run_state(&c, proj, run_id, "running").await;
            run_id
        }
    };

    let assert_cancelled_on_runner = |run_id: Uuid| {
        let cancelled = cancelled_runs.clone();
        let notify = cancelled_notify.clone();
        async move {
            let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
            while !cancelled.lock().unwrap().contains(&run_id) {
                let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
                assert!(
                    !remaining.is_zero(),
                    "run {run_id} was not cancelled within 5s"
                );
                let _ = timeout(Duration::from_millis(50), notify.notified()).await;
            }
        }
    };

    // 1. Member removed -> run cancelled within 5s, pages give 404 at once.
    let (rem_id, rem_caller) = ApiCaller::new(&server, "198.51.100.16").await;
    let rem_member_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO project_members (id, project_id, user_id, role) VALUES ($1, $2, $3, 'editor')",
    )
    .bind(rem_member_id)
    .bind(project_id)
    .bind(rem_id)
    .execute(&db)
    .await
    .unwrap();
    let run_rem = start_open(&rem_caller, project_id, source_id).await;
    let (st, _) = owner
        .req(
            Method::DELETE,
            &format!("/api/v1/projects/{project_id}/members/{rem_member_id}"),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (st, _) = rem_caller
        .req(
            Method::GET,
            &format!("/api/v1/projects/{project_id}/query-runs/{run_rem}/rows"),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    assert_cancelled_on_runner(run_rem).await;

    // 2. Member leaves -> run cancelled within 5s, pages give 404 at once.
    let (leave_id, leave_caller) = ApiCaller::new(&server, "198.51.100.17").await;
    add_member(&db, project_id, leave_id, "editor").await;
    let run_leave = start_open(&leave_caller, project_id, source_id).await;
    let (st, _) = leave_caller
        .req(
            Method::POST,
            &format!("/api/v1/projects/{project_id}/leave"),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (st, _) = leave_caller
        .req(
            Method::GET,
            &format!("/api/v1/projects/{project_id}/query-runs/{run_leave}/rows"),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    assert_cancelled_on_runner(run_leave).await;

    // 3. Member demoted to viewer -> run cancelled within 5s, pages give 403 at once.
    let (dem_id, dem_caller) = ApiCaller::new(&server, "198.51.100.18").await;
    let dem_member_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO project_members (id, project_id, user_id, role) VALUES ($1, $2, $3, 'editor')",
    )
    .bind(dem_member_id)
    .bind(project_id)
    .bind(dem_id)
    .execute(&db)
    .await
    .unwrap();
    let run_dem = start_open(&dem_caller, project_id, source_id).await;
    let (st, _) = owner
        .req(
            Method::PATCH,
            &format!("/api/v1/projects/{project_id}/members/{dem_member_id}"),
            Some(json!({ "role": "viewer" })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = dem_caller
        .req(
            Method::GET,
            &format!("/api/v1/projects/{project_id}/query-runs/{run_dem}/rows"),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert_cancelled_on_runner(run_dem).await;

    // 4. Account deleted (shared project member) -> run cancelled within 5s, pages give 401.
    let (del_user_id, del_user_caller) = ApiCaller::new(&server, "198.51.100.19").await;
    add_member(&db, project_id, del_user_id, "editor").await;
    let del_email: String = sqlx::query_scalar("SELECT email FROM users WHERE id = $1")
        .bind(del_user_id)
        .fetch_one(&db)
        .await
        .unwrap();
    let run_del_user = start_open(&del_user_caller, project_id, source_id).await;
    let (st, body) = del_user_caller
        .req(
            Method::DELETE,
            "/api/v1/auth/account",
            Some(json!({ "confirm_email": del_email })),
        )
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT, "{body}");
    let (st, _) = del_user_caller
        .req(
            Method::GET,
            &format!("/api/v1/projects/{project_id}/query-runs/{run_del_user}/rows"),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    assert_cancelled_on_runner(run_del_user).await;

    // 5. Source connection changed -> open run on that source cancelled within 5s.
    let run_src_patch = start_open(&owner, project_id, source_id).await;
    let (st, body) = owner
        .req(
            Method::PATCH,
            &format!("/api/v1/projects/{project_id}/sources/{source_id}"),
            Some(json!({ "config": { "host": "127.0.0.1" } })),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_cancelled_on_runner(run_src_patch).await;
    wait_for_run_state(&owner, project_id, run_src_patch, "cancelled").await;

    // 6. Source deleted -> open run on that source cancelled within 5s.
    let run_src_del = start_open(&owner, project_id, source_id).await;
    let (st, _) = owner
        .req(
            Method::DELETE,
            &format!("/api/v1/projects/{project_id}/sources/{source_id}"),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    assert_cancelled_on_runner(run_src_del).await;
    wait_for_run_state(&owner, project_id, run_src_del, "cancelled").await;

    // 7. Project moved to another runner -> open run cancelled within 5s, succeeded run gives 410.
    // Re-create a disposable source after deletion so no source blocks detaching the runner.
    let old_done_run = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO query_runs (
             id, project_id, runner_id, started_by, sql, state, timeout_secs, finished_at
         )
         VALUES ($1, $2, $3, $4, 'SELECT 1', 'succeeded', 30, now())",
    )
    .bind(old_done_run)
    .bind(project_id)
    .bind(id.runner_id)
    .bind(owner_id)
    .execute(&db)
    .await
    .unwrap();
    let disposable_source = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO sources (id, project_id, runner_id, name, kind)
         VALUES ($1, $2, $3, 'Temp DB', 'postgres')",
    )
    .bind(disposable_source)
    .bind(project_id)
    .bind(id.runner_id)
    .execute(&db)
    .await
    .unwrap();
    let run_moved = start_open(&owner, project_id, disposable_source).await;
    // Remove disposable source so runner can be detached (in real usage, revoked runner also allows move).
    sqlx::query("DELETE FROM sources WHERE id = $1")
        .bind(disposable_source)
        .execute(&db)
        .await
        .unwrap();
    let (st, body) = owner
        .req(
            Method::PATCH,
            &format!("/api/v1/projects/{project_id}"),
            Some(json!({ "runner_id": null })),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_cancelled_on_runner(run_moved).await;
    let (st, body) = owner
        .req(
            Method::GET,
            &format!("/api/v1/projects/{project_id}/query-runs/{old_done_run}/rows"),
            None,
        )
        .await;
    assert_eq!(
        (st, body["code"].as_str()),
        (StatusCode::GONE, Some("result_expired"))
    );

    // 8. Project deleted -> open run cancelled within 5s, pages give 404 at once.
    let (st, body) = owner
        .req(
            Method::PATCH,
            &format!("/api/v1/projects/{project_id}"),
            Some(json!({ "runner_id": id.runner_id })),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    let del_source_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO sources (id, project_id, runner_id, name, kind)
         VALUES ($1, $2, $3, 'Doomed DB', 'postgres')",
    )
    .bind(del_source_id)
    .bind(project_id)
    .bind(id.runner_id)
    .execute(&db)
    .await
    .unwrap();
    let run_del_proj = start_open(&owner, project_id, del_source_id).await;
    let (st, body) = owner
        .req(
            Method::DELETE,
            &format!("/api/v1/projects/{project_id}"),
            Some(json!({ "confirm_name": "Revocation Project" })),
        )
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT, "{body}");
    let (st, _) = owner
        .req(
            Method::GET,
            &format!("/api/v1/projects/{project_id}/query-runs/{run_del_proj}/rows"),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    assert_cancelled_on_runner(run_del_proj).await;
}

#[sqlx::test]
async fn part_c_contract_edge_cases_and_cancel_fallbacks(db: PgPool) {
    let server = start_on(db.clone(), test_runners(), Router::new()).await;
    let id = identity();
    let (owner_id, owner) = ApiCaller::new(&server, "198.51.100.30").await;
    let (project_id, source_id) =
        seed_paired_project_and_source(&db, owner_id, id.runner_id, "Part C Contract").await;

    let dropped_on_found_false = Arc::new(AtomicUsize::new(0));
    let dropped_flag = dropped_on_found_false.clone();
    let open_cancel = tokio_util::sync::CancellationToken::new();
    let open_cancel_run = open_cancel.clone();
    let open_cancel_rpc = open_cancel.clone();
    let sql_by_run: Arc<Mutex<HashMap<Uuid, String>>> = Arc::new(Mutex::new(HashMap::new()));
    let sql_map_run = sql_by_run.clone();
    let sql_map_cancel = sql_by_run.clone();
    let sql_map_read = sql_by_run.clone();

    let handlers = Handlers::new()
        .on(move |req: RunQuery, incoming: Incoming<RunQuery>| {
            let dropped_flag = dropped_flag.clone();
            let open_cancel = open_cancel_run.clone();
            let sql_map = sql_map_run.clone();
            async move {
                let mut plan_bytes = Vec::new();
                while let Some(chunk) = incoming.receive().await? {
                    plan_bytes.extend_from_slice(&chunk);
                }
                let plan: Value = serde_json::from_slice(&plan_bytes).unwrap();
                let sql = plan["sql"].as_str().unwrap().to_owned();
                sql_map.lock().unwrap().insert(req.run_id, sql.clone());
                match sql.as_str() {
                    "SELECT 'queue_full'" => Ok(RunEnd {
                        state: EndState::Failed,
                        rows: 0,
                        bytes: 0,
                        elapsed_ms: 0,
                        cut: None,
                        parameters: Vec::new(),
                        error: Some(RunError {
                            code: "queue_full".to_owned(),
                            message: "queue full".to_owned(),
                            position: None,
                        }),
                    }),
                    "SELECT 'shutting_down'" => Ok(RunEnd {
                        state: EndState::Failed,
                        rows: 0,
                        bytes: 0,
                        elapsed_ms: 0,
                        cut: None,
                        parameters: Vec::new(),
                        error: Some(RunError {
                            code: "shutting_down".to_owned(),
                            message: "shutting down".to_owned(),
                            position: None,
                        }),
                    }),
                    "SELECT 'sql_too_large'" => Ok(RunEnd {
                        state: EndState::Failed,
                        rows: 0,
                        bytes: 0,
                        elapsed_ms: 0,
                        cut: None,
                        parameters: Vec::new(),
                        error: Some(RunError {
                            code: "sql_too_large".to_owned(),
                            message: "sql too large".to_owned(),
                            position: None,
                        }),
                    }),
                    "SELECT 'query_plan_too_large'" => {
                        Err(Failure::new("query_plan_too_large", "too large"))
                    }
                    "SELECT 'found_false_cancel'" => {
                        incoming.emit(&RunEvent::Running).await?;
                        incoming.stop().cancelled().await;
                        dropped_flag.fetch_add(1, Ordering::Relaxed);
                        Ok(RunEnd {
                            state: EndState::Cancelled,
                            rows: 0,
                            bytes: 0,
                            elapsed_ms: 1,
                            cut: None,
                            parameters: Vec::new(),
                            error: None,
                        })
                    }
                    "SELECT 'slow_cancel_unconfirmed'" => {
                        incoming.emit(&RunEvent::Running).await?;
                        tokio::select! {
                            () = incoming.stop().cancelled() => {}
                            () = tokio::time::sleep(Duration::from_secs(10)) => {}
                        }
                        Ok(RunEnd {
                            state: EndState::Cancelled,
                            rows: 0,
                            bytes: 0,
                            elapsed_ms: 1,
                            cut: None,
                            parameters: Vec::new(),
                            error: None,
                        })
                    }
                    "SELECT 'open_before_first_row'" => {
                        incoming.emit(&RunEvent::Running).await?;
                        tokio::select! {
                            () = incoming.stop().cancelled() => {}
                            () = open_cancel.cancelled() => {}
                        }
                        Ok(RunEnd {
                            state: EndState::Cancelled,
                            rows: 0,
                            bytes: 0,
                            elapsed_ms: 1,
                            cut: None,
                            parameters: Vec::new(),
                            error: None,
                        })
                    }
                    _ => Ok(RunEnd {
                        state: EndState::Succeeded,
                        rows: 0,
                        bytes: 0,
                        elapsed_ms: 1,
                        cut: None,
                        parameters: Vec::new(),
                        error: None,
                    }),
                }
            }
        })
        .on(move |req: CancelQuery, _| {
            let open_cancel_rpc = open_cancel_rpc.clone();
            let sql_map = sql_map_cancel.clone();
            async move {
                let sql = sql_map.lock().unwrap().get(&req.run_id).cloned();
                match sql.as_deref() {
                    Some("SELECT 'found_false_cancel'") => {
                        Ok::<CancelAnswer, Failure>(CancelAnswer { found: false })
                    }
                    Some("SELECT 'slow_cancel_unconfirmed'") => {
                        tokio::time::sleep(Duration::from_secs(6)).await;
                        Err(Failure::new(
                            "cancel_unconfirmed",
                            "did not stop within grace",
                        ))
                    }
                    Some("SELECT 'open_before_first_row'") => {
                        open_cancel_rpc.cancel();
                        Ok(CancelAnswer { found: true })
                    }
                    _ => Ok(CancelAnswer { found: true }),
                }
            }
        })
        .on(move |req: ReadRows, incoming: Incoming<ReadRows>| {
            let sql_map = sql_map_read.clone();
            async move {
                let sql = sql_map.lock().unwrap().get(&req.run_id).cloned();
                match sql.as_deref() {
                    Some("SELECT 'open_before_first_row'") => {
                        incoming
                            .send(Bytes::from_static(b"{\"columns\":[]}\n"))
                            .await?;
                        Ok(RowsPage {
                            count: 0,
                            next_offset: Some(0),
                            ready: 0,
                            complete: false,
                        })
                    }
                    _ => Err(Failure::new("result_not_found", "gone")),
                }
            }
        });

    let _runner = connect(server.address, id, handlers).await;
    known(&server.state, id.runner_id).await;

    // 1. RunEnd & Failure code mappings.
    for (sql, want_code) in [
        ("SELECT 'queue_full'", "too_many_queries"),
        ("SELECT 'shutting_down'", "runner_offline"),
        ("SELECT 'sql_too_large'", "sql_too_large"),
        ("SELECT 'query_plan_too_large'", "invalid_request"),
    ] {
        let (st, created) = owner
            .req(
                Method::POST,
                &format!("/api/v1/projects/{project_id}/query-runs"),
                Some(json!({ "source_id": source_id, "sql": sql })),
            )
            .await;
        assert_eq!(st, StatusCode::ACCEPTED, "{created}");
        let run_id: Uuid = created["id"].as_str().unwrap().parse().unwrap();
        let done = wait_for_run_state(&owner, project_id, run_id, "failed").await;
        assert_eq!(done["error"]["code"], want_code, "{sql}: {done}");
        // Rows of a failed run give 410 result_expired.
        let (rst, rbody) = owner
            .req(
                Method::GET,
                &format!("/api/v1/projects/{project_id}/query-runs/{run_id}/rows"),
                None,
            )
            .await;
        assert_eq!(
            (rst, rbody["code"].as_str()),
            (StatusCode::GONE, Some("result_expired"))
        );
    }

    // 2. Succeeded run whose file is gone (`result_not_found`) gives 410 result_expired.
    let (st, ok_created) = owner
        .req(
            Method::POST,
            &format!("/api/v1/projects/{project_id}/query-runs"),
            Some(json!({ "source_id": source_id, "sql": "SELECT 'gone_after_restart'" })),
        )
        .await;
    assert_eq!(st, StatusCode::ACCEPTED);
    let ok_id: Uuid = ok_created["id"].as_str().unwrap().parse().unwrap();
    wait_for_run_state(&owner, project_id, ok_id, "succeeded").await;
    let (rst, rbody) = owner
        .req(
            Method::GET,
            &format!("/api/v1/projects/{project_id}/query-runs/{ok_id}/rows"),
            None,
        )
        .await;
    assert_eq!(
        (rst, rbody["code"].as_str()),
        (StatusCode::GONE, Some("result_expired"))
    );

    // 3. Page before first row with empty header (`columns: []`, `ready: 0`, `complete: false`).
    let (st, open_created) = owner
        .req(
            Method::POST,
            &format!("/api/v1/projects/{project_id}/query-runs"),
            Some(json!({ "source_id": source_id, "sql": "SELECT 'open_before_first_row'" })),
        )
        .await;
    assert_eq!(st, StatusCode::ACCEPTED);
    let open_id: Uuid = open_created["id"].as_str().unwrap().parse().unwrap();
    wait_for_run_state(&owner, project_id, open_id, "running").await;
    let (rst, empty_page) = owner
        .req(
            Method::GET,
            &format!("/api/v1/projects/{project_id}/query-runs/{open_id}/rows"),
            None,
        )
        .await;
    assert_eq!(rst, StatusCode::OK, "{empty_page}");
    assert_eq!(empty_page["columns"].as_array().unwrap().len(), 0);
    assert_eq!(empty_page["rows_ready"], 0);
    assert_eq!(empty_page["complete"], false);
    server.state.query_runs.cancel_run(open_id);
    wait_for_run_state(&owner, project_id, open_id, "cancelled").await;

    // 4. `queries.cancel` answering `found: false` drops the RunQuery call and marks cancelled.
    let (st, ff_created) = owner
        .req(
            Method::POST,
            &format!("/api/v1/projects/{project_id}/query-runs"),
            Some(json!({ "source_id": source_id, "sql": "SELECT 'found_false_cancel'" })),
        )
        .await;
    assert_eq!(st, StatusCode::ACCEPTED);
    let ff_id: Uuid = ff_created["id"].as_str().unwrap().parse().unwrap();
    wait_for_run_state(&owner, project_id, ff_id, "running").await;
    let (st, _) = owner
        .req(
            Method::POST,
            &format!("/api/v1/projects/{project_id}/query-runs/{ff_id}/cancel"),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::ACCEPTED);
    wait_for_run_state(&owner, project_id, ff_id, "cancelled").await;
    let deadline = tokio::time::Instant::now() + PATIENCE;
    while dropped_on_found_false.load(Ordering::Relaxed) == 0 {
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // Rows of cancelled run give 410 result_expired.
    let (rst, rbody) = owner
        .req(
            Method::GET,
            &format!("/api/v1/projects/{project_id}/query-runs/{ff_id}/rows"),
            None,
        )
        .await;
    assert_eq!(
        (rst, rbody["code"].as_str()),
        (StatusCode::GONE, Some("result_expired"))
    );

    // 5. `queries.cancel` taking 6 s and failing with `cancel_unconfirmed` marks failed.
    let (st, slow_created) = owner
        .req(
            Method::POST,
            &format!("/api/v1/projects/{project_id}/query-runs"),
            Some(json!({ "source_id": source_id, "sql": "SELECT 'slow_cancel_unconfirmed'" })),
        )
        .await;
    assert_eq!(st, StatusCode::ACCEPTED);
    let slow_id: Uuid = slow_created["id"].as_str().unwrap().parse().unwrap();
    wait_for_run_state(&owner, project_id, slow_id, "running").await;
    let (st, _) = owner
        .req(
            Method::POST,
            &format!("/api/v1/projects/{project_id}/query-runs/{slow_id}/cancel"),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::ACCEPTED);
    let slow_done = wait_for_run_state(&owner, project_id, slow_id, "failed").await;
    assert_eq!(slow_done["error"]["code"], "cancel_unconfirmed");
}

#[sqlx::test]
async fn untrusted_run_end_with_nul_bytes_and_excess_fields_never_leaves_run_open(db: PgPool) {
    let server = start_on(db.clone(), test_runners(), Router::new()).await;
    let id = identity();
    let (owner_id, owner) = ApiCaller::new(&server, "198.51.100.31").await;
    let (project_id, source_id) =
        seed_paired_project_and_source(&db, owner_id, id.runner_id, "Hostile RunEnd").await;

    let handlers = Handlers::new().on(|_req: RunQuery, incoming: Incoming<RunQuery>| async move {
        let mut plan_bytes = Vec::new();
        while let Some(chunk) = incoming.receive().await? {
            plan_bytes.extend_from_slice(&chunk);
        }
        let plan: Value = serde_json::from_slice(&plan_bytes).unwrap();
        let sql = plan["sql"].as_str().unwrap().to_owned();
        if sql.contains("bad_error") {
            let mut params = Vec::new();
            for i in 0..150 {
                params.push(ParameterInfo {
                    name: format!("p\0_{i}_").repeat(10),
                    kind: "text\0_kind_".repeat(10),
                });
            }
            Ok(RunEnd {
                state: EndState::Failed,
                rows: 0,
                bytes: 0,
                elapsed_ms: 5,
                cut: None,
                parameters: params,
                error: Some(RunError {
                    code: "bad\0code_".repeat(20),
                    message: "bad\0message".to_owned(),
                    position: None,
                }),
            })
        } else {
            Ok(RunEnd {
                state: EndState::Succeeded,
                rows: 3,
                bytes: 15,
                elapsed_ms: 4,
                cut: None,
                parameters: vec![ParameterInfo {
                    name: "a\0b".to_owned(),
                    kind: "text".to_owned(),
                }],
                error: None,
            })
        }
    });

    let _runner = connect(server.address, id, handlers).await;
    known(&server.state, id.runner_id).await;
    let mut ws = browser::open_as(&server, &owner.token).await;

    for (sql, expected_state) in [
        ("SELECT 'bad_error'", "failed"),
        ("SELECT 'bad_param_only'", "succeeded"),
    ] {
        let (st, created) = owner
            .req(
                Method::POST,
                &format!("/api/v1/projects/{project_id}/query-runs"),
                Some(json!({ "source_id": source_id, "sql": sql })),
            )
            .await;
        assert_eq!(st, StatusCode::ACCEPTED, "{created}");
        let run_id: Uuid = created["id"].as_str().unwrap().parse().unwrap();

        let done = wait_for_run_state(&owner, project_id, run_id, expected_state).await;
        assert!(done["finished_at"].is_string(), "{done}");
        assert!(done["parameters"].as_array().unwrap().len() <= 100);
        assert!(!done.to_string().contains("\\u0000"), "{done}");
        if expected_state == "failed" {
            assert!(done["error"]["code"].as_str().unwrap().len() <= 64);
        }

        let (cst, cbody) = owner
            .req(
                Method::POST,
                &format!("/api/v1/projects/{project_id}/query-runs/{run_id}/cancel"),
                None,
            )
            .await;
        assert_eq!(cst, StatusCode::OK, "{cbody}");
        assert_eq!(cbody["state"], expected_state);

        // Terminal live event must arrive once the DB transition succeeds.
        let mut saw_terminal = false;
        let deadline = tokio::time::Instant::now() + PATIENCE;
        while tokio::time::Instant::now() < deadline {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if let Ok(ev) = tokio::time::timeout(remaining, next_event(&mut ws)).await
                && ev["type"] == "query_run_changed"
                && ev["run_id"] == run_id.to_string()
                && ev["state"] == expected_state
            {
                saw_terminal = true;
                break;
            }
        }
        assert!(saw_terminal, "never received terminal event for {run_id}");
    }
}

#[sqlx::test]
async fn start_query_run_accepts_one_mib_params_and_rejects_over_limit_with_invalid_parameter(
    db: PgPool,
) {
    let server = start_on(db.clone(), test_runners(), Router::new()).await;
    let id = identity();
    let (owner_id, owner) = ApiCaller::new(&server, "198.51.100.32").await;
    let (project_id, source_id) =
        seed_paired_project_and_source(&db, owner_id, id.runner_id, "One MiB Params").await;

    let handlers = Handlers::new().on(|_req: RunQuery, incoming: Incoming<RunQuery>| async move {
        while let Some(_chunk) = incoming.receive().await? {}
        Ok(RunEnd {
            state: EndState::Succeeded,
            rows: 1,
            bytes: 4,
            elapsed_ms: 2,
            cut: None,
            parameters: Vec::new(),
            error: None,
        })
    });
    let _runner = connect(server.address, id, handlers).await;
    known(&server.state, id.runner_id).await;

    let one_mib = "a".repeat(MAX_PARAM_VALUE_BYTES);
    let (st, created) = owner
        .req(
            Method::POST,
            &format!("/api/v1/projects/{project_id}/query-runs"),
            Some(json!({
                "source_id": source_id,
                "sql": "SELECT :big",
                "params": {
                    "big": { "type": "text", "value": one_mib }
                }
            })),
        )
        .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{created}");
    let run_id: Uuid = created["id"].as_str().unwrap().parse().unwrap();
    wait_for_run_state(&owner, project_id, run_id, "succeeded").await;

    let over_one_mib = "a".repeat(MAX_PARAM_VALUE_BYTES + 1);
    let (st, err_body) = owner
        .req(
            Method::POST,
            &format!("/api/v1/projects/{project_id}/query-runs"),
            Some(json!({
                "source_id": source_id,
                "sql": "SELECT :big",
                "params": {
                    "big": { "type": "text", "value": over_one_mib }
                }
            })),
        )
        .await;
    assert_eq!(
        (st, err_body["code"].as_str()),
        (StatusCode::BAD_REQUEST, Some("invalid_parameter")),
        "{err_body}"
    );
}
