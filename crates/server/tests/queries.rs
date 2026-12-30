mod support;

use data2dash_server::features::queries::{
    FinishQueryRun, NewQueryRun, ParameterInfoDto, QueryRun, QueryRunState, fail_interrupted_runs,
    find_run, finish_run, insert_run, list_runs, mark_run_running, trim_project_runs,
};
use sqlx::PgPool;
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
