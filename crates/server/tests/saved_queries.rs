mod support;

use axum::{
    Router,
    body::Body,
    http::{Request, StatusCode, header},
};
use data2dash_server::{
    app,
    features::saved_queries::{
        NewSavedQuery, UpsertSavedQueryOutcome, get_by_id, get_by_name, mark_run_result,
        upsert_sql_query,
    },
};
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

struct SeededProject {
    owner_id: Uuid,
    owner_cookie: String,
    editor_cookie: String,
    viewer_cookie: String,
    stranger_cookie: String,
    project_id: Uuid,
    source_id: Uuid,
    other_source_id: Uuid,
    foreign_project_id: Uuid,
    foreign_source_id: Uuid,
}

async fn send_json(
    app: &Router,
    peer: &str,
    method: &str,
    path: &str,
    cookie: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder()
        .method(method)
        .uri(path)
        .header(header::ORIGIN, support::PUBLIC_URL)
        .header(header::COOKIE, cookie);
    let req_body = match body {
        Some(value) => {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
            Body::from(value.to_string())
        }
        None => Body::empty(),
    };
    let response = support::send(app, peer, builder.body(req_body).unwrap()).await;
    let status = response.status();
    let text = support::text(response).await;
    let json = if text.is_empty() {
        Value::Null
    } else {
        serde_json::from_str(&text).unwrap_or(Value::String(text))
    };
    (status, json)
}

async fn seed_runner_and_source(
    db: &PgPool,
    owner_id: Uuid,
    project_id: Uuid,
    name: &str,
) -> (Uuid, Uuid) {
    let runner_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO runners (
             id, account_id, name, pairing_code_hash, pairing_expires_at, paired_at,
             signing_key, sealing_key, sealing_key_signature
         )
         VALUES ($1, $2, 'Test Runner', $3, now() + interval '1 hour', now(), $4, $5, $6)",
    )
    .bind(runner_id)
    .bind(owner_id)
    .bind(Uuid::now_v7().as_bytes().repeat(2))
    .bind(Uuid::now_v7().as_bytes().repeat(2))
    .bind(Uuid::now_v7().as_bytes().repeat(2))
    .bind(Uuid::now_v7().as_bytes().repeat(4))
    .execute(db)
    .await
    .unwrap();

    sqlx::query("UPDATE projects SET runner_id = $2 WHERE id = $1")
        .bind(project_id)
        .bind(runner_id)
        .execute(db)
        .await
        .unwrap();

    let source_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO sources (id, project_id, runner_id, name, kind)
         VALUES ($1, $2, $3, $4, 'postgres')",
    )
    .bind(source_id)
    .bind(project_id)
    .bind(runner_id)
    .bind(name)
    .execute(db)
    .await
    .unwrap();

    (runner_id, source_id)
}

async fn seed(db: &PgPool) -> SeededProject {
    let owner_token = Uuid::now_v7().to_string();
    let editor_token = Uuid::now_v7().to_string();
    let viewer_token = Uuid::now_v7().to_string();
    let stranger_token = Uuid::now_v7().to_string();

    let owner_id = support::accounts::sign_in(db, &owner_token).await;
    let editor_id = support::accounts::sign_in(db, &editor_token).await;
    let viewer_id = support::accounts::sign_in(db, &viewer_token).await;
    let stranger_id = support::accounts::sign_in(db, &stranger_token).await;

    let project_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO projects (id, owner_id, name, gradient_seed)
         VALUES ($1, $2, 'Saved Queries Project', '0123456789abcdef0123456789abcdef')",
    )
    .bind(project_id)
    .bind(owner_id)
    .execute(db)
    .await
    .unwrap();

    for (uid, role) in [
        (owner_id, "owner"),
        (editor_id, "editor"),
        (viewer_id, "viewer"),
    ] {
        sqlx::query(
            "INSERT INTO project_members (id, project_id, user_id, role)
             VALUES ($1, $2, $3, $4)",
        )
        .bind(Uuid::now_v7())
        .bind(project_id)
        .bind(uid)
        .bind(role)
        .execute(db)
        .await
        .unwrap();
    }

    let (runner_id, source_id) = seed_runner_and_source(db, owner_id, project_id, "Main DB").await;
    let other_source_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO sources (id, project_id, runner_id, name, kind)
         VALUES ($1, $2, $3, 'Secondary DB', 'postgres')",
    )
    .bind(other_source_id)
    .bind(project_id)
    .bind(runner_id)
    .execute(db)
    .await
    .unwrap();

    let foreign_project_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO projects (id, owner_id, name, gradient_seed)
         VALUES ($1, $2, 'Foreign Project', 'fedcba9876543210fedcba9876543210')",
    )
    .bind(foreign_project_id)
    .bind(stranger_id)
    .execute(db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO project_members (id, project_id, user_id, role)
         VALUES ($1, $2, $3, 'owner')",
    )
    .bind(Uuid::now_v7())
    .bind(foreign_project_id)
    .bind(stranger_id)
    .execute(db)
    .await
    .unwrap();
    let (_, foreign_source_id) =
        seed_runner_and_source(db, stranger_id, foreign_project_id, "Foreign DB").await;

    SeededProject {
        owner_id,
        owner_cookie: support::accounts::cookie(&owner_token),
        editor_cookie: support::accounts::cookie(&editor_token),
        viewer_cookie: support::accounts::cookie(&viewer_token),
        stranger_cookie: support::accounts::cookie(&stranger_token),
        project_id,
        source_id,
        other_source_id,
        foreign_project_id,
        foreign_source_id,
    }
}

#[sqlx::test]
async fn crud_and_source_filtering(db: PgPool) {
    let seeded = seed(&db).await;
    let app = app::router(support::state(db));
    let base = format!("/api/v1/projects/{}/saved-queries", seeded.project_id);

    let (status, empty) = send_json(
        &app,
        "198.51.100.1",
        "GET",
        &base,
        &seeded.owner_cookie,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(empty, json!([]));

    let (status, created) = send_json(
        &app,
        "198.51.100.1",
        "POST",
        &base,
        &seeded.editor_cookie,
        Some(json!({
            "source_id": seeded.source_id,
            "name": "  daily_orders  ",
            "sql": "SELECT count(*) FROM orders",
            "description": "  Daily order count  "
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let query_id = created["id"].as_str().unwrap().to_owned();
    assert_eq!(created["project_id"], seeded.project_id.to_string());
    assert_eq!(created["source_id"], seeded.source_id.to_string());
    assert_eq!(created["name"], "daily_orders");
    assert_eq!(created["sql"], "SELECT count(*) FROM orders");
    assert_eq!(created["description"], "Daily order count");
    assert_eq!(created["last_run_id"], Value::Null);
    assert_eq!(created["last_run_ok"], false);
    assert!(created["created_by"].is_string());

    let (status, sourceless) = send_json(
        &app,
        "198.51.100.1",
        "POST",
        &base,
        &seeded.owner_cookie,
        Some(json!({
            "name": "_draft_query",
            "sql": "SELECT 1"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(sourceless["source_id"], Value::Null);

    let (status, all) = send_json(
        &app,
        "198.51.100.1",
        "GET",
        &base,
        &seeded.owner_cookie,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(all.as_array().unwrap().len(), 2);

    let filtered_url = format!("{base}?source_id={}", seeded.source_id);
    let (status, filtered) = send_json(
        &app,
        "198.51.100.1",
        "GET",
        &filtered_url,
        &seeded.owner_cookie,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(filtered.as_array().unwrap().len(), 1);
    assert_eq!(filtered[0]["id"], query_id);

    let item_url = format!("{base}/{query_id}");
    let (status, fetched) = send_json(
        &app,
        "198.51.100.1",
        "GET",
        &item_url,
        &seeded.owner_cookie,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(fetched["name"], "daily_orders");

    let (status, updated) = send_json(
        &app,
        "198.51.100.1",
        "PATCH",
        &item_url,
        &seeded.owner_cookie,
        Some(json!({
            "source_id": seeded.other_source_id,
            "name": "orders_v2",
            "sql": "SELECT id FROM orders",
            "description": null
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(updated["source_id"], seeded.other_source_id.to_string());
    assert_eq!(updated["name"], "orders_v2");
    assert_eq!(updated["sql"], "SELECT id FROM orders");
    assert_eq!(updated["description"], Value::Null);

    let (status, cleared_source) = send_json(
        &app,
        "198.51.100.1",
        "PATCH",
        &item_url,
        &seeded.owner_cookie,
        Some(json!({ "source_id": null })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(cleared_source["source_id"], Value::Null);

    let (status, deleted) = send_json(
        &app,
        "198.51.100.1",
        "DELETE",
        &item_url,
        &seeded.editor_cookie,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(deleted, Value::Null);

    let (status, after_delete) = send_json(
        &app,
        "198.51.100.1",
        "GET",
        &item_url,
        &seeded.owner_cookie,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(after_delete["code"], "not_found");
}

#[sqlx::test]
async fn name_sql_description_validation_and_uniqueness(db: PgPool) {
    let seeded = seed(&db).await;
    let app = app::router(support::state(db));
    let base = format!("/api/v1/projects/{}/saved-queries", seeded.project_id);

    let max_valid_name = format!("a{}", "b".repeat(62));
    for valid_name in ["a", "_q1", "Revenue_2026", max_valid_name.as_str()] {
        let (status, _) = send_json(
            &app,
            "198.51.100.2",
            "POST",
            &base,
            &seeded.owner_cookie,
            Some(json!({
                "source_id": seeded.source_id,
                "name": valid_name,
                "sql": "SELECT 1"
            })),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "valid name: {valid_name}");
    }

    let too_long_name = format!("a{}", "b".repeat(63));
    for invalid_name in [
        "",
        "   ",
        "1starts_with_digit",
        "has space",
        "has-dash",
        "has.dot",
        "semi;colon",
        "tên_tiếng_việt",
        too_long_name.as_str(),
    ] {
        let (status, body) = send_json(
            &app,
            "198.51.100.3",
            "POST",
            &base,
            &seeded.owner_cookie,
            Some(json!({
                "source_id": seeded.source_id,
                "name": invalid_name,
                "sql": "SELECT 1"
            })),
        )
        .await;
        assert_eq!(
            (status, body["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("saved_query_name_invalid")),
            "invalid name: {invalid_name}"
        );
    }

    // Duplicate name in the same project fails with 409 saved_query_name_taken.
    let (status, dup) = send_json(
        &app,
        "198.51.100.4",
        "POST",
        &base,
        &seeded.owner_cookie,
        Some(json!({
            "source_id": seeded.source_id,
            "name": "Revenue_2026",
            "sql": "SELECT 2"
        })),
    )
    .await;
    assert_eq!(
        (status, dup["code"].as_str()),
        (StatusCode::CONFLICT, Some("saved_query_name_taken"))
    );

    // Same name in another project is allowed.
    let foreign_base = format!(
        "/api/v1/projects/{}/saved-queries",
        seeded.foreign_project_id
    );
    let (status, _) = send_json(
        &app,
        "198.51.100.4",
        "POST",
        &foreign_base,
        &seeded.stranger_cookie,
        Some(json!({
            "source_id": seeded.foreign_source_id,
            "name": "Revenue_2026",
            "sql": "SELECT 1"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    // Renaming via PATCH to an existing name in the same project fails with 409.
    let (status, list) = send_json(
        &app,
        "198.51.100.4",
        "GET",
        &base,
        &seeded.owner_cookie,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let first_id = list[0]["id"].as_str().unwrap();
    let (status, patch_dup) = send_json(
        &app,
        "198.51.100.4",
        "PATCH",
        &format!("{base}/{first_id}"),
        &seeded.owner_cookie,
        Some(json!({ "name": "_q1" })),
    )
    .await;
    assert_eq!(
        (status, patch_dup["code"].as_str()),
        (StatusCode::CONFLICT, Some("saved_query_name_taken"))
    );

    // Oversized SQL (> 65536 bytes) and blank/NUL SQL are rejected.
    let big_sql = format!("SELECT '{}'", "x".repeat(65_536));
    let (status, big_body) = send_json(
        &app,
        "198.51.100.5",
        "POST",
        &base,
        &seeded.owner_cookie,
        Some(json!({ "name": "too_big", "sql": big_sql })),
    )
    .await;
    assert_eq!(
        (status, big_body["code"].as_str()),
        (StatusCode::BAD_REQUEST, Some("sql_too_large"))
    );

    for bad_sql in ["   ", "SELECT 1\0"] {
        let (status, bad_body) = send_json(
            &app,
            "198.51.100.5",
            "POST",
            &base,
            &seeded.owner_cookie,
            Some(json!({ "name": "bad_sql", "sql": bad_sql })),
        )
        .await;
        assert_eq!(
            (status, bad_body["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("invalid_request"))
        );
    }

    // Description > 2000 chars is rejected.
    let long_desc = "d".repeat(2001);
    let (status, desc_body) = send_json(
        &app,
        "198.51.100.5",
        "POST",
        &base,
        &seeded.owner_cookie,
        Some(json!({
            "name": "long_desc",
            "sql": "SELECT 1",
            "description": long_desc
        })),
    )
    .await;
    assert_eq!(
        (status, desc_body["code"].as_str()),
        (StatusCode::BAD_REQUEST, Some("description_too_long"))
    );
}

#[sqlx::test]
async fn foreign_source_is_rejected(db: PgPool) {
    let seeded = seed(&db).await;
    let app = app::router(support::state(db.clone()));
    let base = format!("/api/v1/projects/{}/saved-queries", seeded.project_id);

    // POST with a source from another project is rejected with 404.
    let (status, body) = send_json(
        &app,
        "198.51.100.6",
        "POST",
        &base,
        &seeded.owner_cookie,
        Some(json!({
            "source_id": seeded.foreign_source_id,
            "name": "cross_project",
            "sql": "SELECT 1"
        })),
    )
    .await;
    assert_eq!(
        (status, body["code"].as_str()),
        (StatusCode::NOT_FOUND, Some("not_found"))
    );
    assert!(
        get_by_name(&db, seeded.project_id, "cross_project")
            .await
            .unwrap()
            .is_none()
    );

    // Create a valid query, then try PATCH with foreign and nonexistent source IDs.
    let (status, created) = send_json(
        &app,
        "198.51.100.6",
        "POST",
        &base,
        &seeded.owner_cookie,
        Some(json!({
            "source_id": seeded.source_id,
            "name": "local_query",
            "sql": "SELECT 1"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let query_id = created["id"].as_str().unwrap();

    for bad_source_id in [seeded.foreign_source_id, Uuid::now_v7()] {
        let (status, body) = send_json(
            &app,
            "198.51.100.6",
            "PATCH",
            &format!("{base}/{query_id}"),
            &seeded.owner_cookie,
            Some(json!({ "source_id": bad_source_id })),
        )
        .await;
        assert_eq!(
            (status, body["code"].as_str()),
            (StatusCode::NOT_FOUND, Some("not_found"))
        );
    }
}

#[sqlx::test]
async fn rights_enforce_run_queries_permission(db: PgPool) {
    let seeded = seed(&db).await;
    let app = app::router(support::state(db));
    let base = format!("/api/v1/projects/{}/saved-queries", seeded.project_id);

    let (status, created) = send_json(
        &app,
        "198.51.100.7",
        "POST",
        &base,
        &seeded.owner_cookie,
        Some(json!({
            "source_id": seeded.source_id,
            "name": "rights_check",
            "sql": "SELECT 1"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let query_id = created["id"].as_str().unwrap();
    let item = format!("{base}/{query_id}");

    for (method, path, body) in [
        ("GET", base.as_str(), None),
        (
            "POST",
            base.as_str(),
            Some(json!({ "name": "viewer_attempt", "sql": "SELECT 1" })),
        ),
        ("GET", item.as_str(), None),
        ("PATCH", item.as_str(), Some(json!({ "sql": "SELECT 2" }))),
        ("DELETE", item.as_str(), None),
    ] {
        let (viewer_status, viewer_body) = send_json(
            &app,
            "198.51.100.8",
            method,
            path,
            &seeded.viewer_cookie,
            body.clone(),
        )
        .await;
        assert_eq!(
            (viewer_status, viewer_body["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("forbidden")),
            "viewer on {method} {path}"
        );

        let (stranger_status, stranger_body) = send_json(
            &app,
            "198.51.100.9",
            method,
            path,
            &seeded.stranger_cookie,
            body,
        )
        .await;
        assert_eq!(
            (stranger_status, stranger_body["code"].as_str()),
            (StatusCode::NOT_FOUND, Some("not_found")),
            "stranger on {method} {path}"
        );
    }
}

#[sqlx::test]
async fn upsert_and_last_run_ok_lifecycle(db: PgPool) {
    let seeded = seed(&db).await;
    let app = app::router(support::state(db.clone()));

    // Foreign source rejected in upsert_sql_query too.
    let foreign_outcome = upsert_sql_query(
        &db,
        NewSavedQuery {
            id: Uuid::now_v7(),
            project_id: seeded.project_id,
            source_id: Some(seeded.foreign_source_id),
            name: "foreign_upsert",
            sql: "SELECT 1",
            description: None,
            created_by: Some(seeded.owner_id),
        },
    )
    .await
    .unwrap();
    assert!(matches!(
        foreign_outcome,
        UpsertSavedQueryOutcome::SourceNotFound
    ));

    // Insert via upsert_sql_query.
    let first_id = Uuid::now_v7();
    let UpsertSavedQueryOutcome::Upserted(inserted) = upsert_sql_query(
        &db,
        NewSavedQuery {
            id: first_id,
            project_id: seeded.project_id,
            source_id: Some(seeded.source_id),
            name: "kpi_revenue",
            sql: "SELECT sum(amount) FROM orders",
            description: Some("Total revenue"),
            created_by: Some(seeded.owner_id),
        },
    )
    .await
    .unwrap() else {
        panic!("expected upsert to succeed");
    };
    assert_eq!(inserted.id, first_id);
    assert!(!inserted.last_run_ok);
    assert_eq!(inserted.last_run_id, None);

    let by_id = get_by_id(&db, seeded.project_id, first_id)
        .await
        .unwrap()
        .unwrap();
    let by_name = get_by_name(&db, seeded.project_id, "kpi_revenue")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(by_id.id, by_name.id);

    // Seed two query runs: one in this project, one in the foreign project.
    let local_run_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO query_runs (
             id, project_id, source_id, started_by, sql, state, timeout_secs, finished_at
         )
         VALUES ($1, $2, $3, $4, 'SELECT sum(amount) FROM orders', 'succeeded', 30, now())",
    )
    .bind(local_run_id)
    .bind(seeded.project_id)
    .bind(seeded.source_id)
    .bind(seeded.owner_id)
    .execute(&db)
    .await
    .unwrap();

    let foreign_run_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO query_runs (
             id, project_id, source_id, sql, state, timeout_secs, finished_at
         )
         VALUES ($1, $2, $3, 'SELECT 1', 'succeeded', 30, now())",
    )
    .bind(foreign_run_id)
    .bind(seeded.foreign_project_id)
    .bind(seeded.foreign_source_id)
    .execute(&db)
    .await
    .unwrap();

    // A run_id from another project cannot be linked.
    assert!(
        mark_run_result(&db, seeded.project_id, first_id, Some(foreign_run_id), true)
            .await
            .unwrap()
            .is_none()
    );

    // Linking the local run marks last_run_ok = true.
    let marked = mark_run_result(&db, seeded.project_id, first_id, Some(local_run_id), true)
        .await
        .unwrap()
        .unwrap();
    assert!(marked.last_run_ok);
    assert_eq!(marked.last_run_id, Some(local_run_id));

    // Updating only description preserves last_run_ok and last_run_id.
    let item = format!(
        "/api/v1/projects/{}/saved-queries/{first_id}",
        seeded.project_id
    );
    let (status, patched_meta) = send_json(
        &app,
        "198.51.100.10",
        "PATCH",
        &item,
        &seeded.owner_cookie,
        Some(json!({ "description": "Updated revenue description" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(patched_meta["last_run_ok"], true);
    assert_eq!(patched_meta["last_run_id"], local_run_id.to_string());

    // Updating SQL resets last_run_ok to false and clears last_run_id.
    let (status, patched_sql) = send_json(
        &app,
        "198.51.100.10",
        "PATCH",
        &item,
        &seeded.owner_cookie,
        Some(json!({ "sql": "SELECT sum(total) FROM orders" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(patched_sql["last_run_ok"], false);
    assert_eq!(patched_sql["last_run_id"], Value::Null);

    // Mark ok again, then verify upsert with same SQL preserves it and changed SQL resets it.
    let marked_again = mark_run_result(&db, seeded.project_id, first_id, Some(local_run_id), true)
        .await
        .unwrap()
        .unwrap();
    assert!(marked_again.last_run_ok);

    let UpsertSavedQueryOutcome::Upserted(same_sql) = upsert_sql_query(
        &db,
        NewSavedQuery {
            id: Uuid::now_v7(),
            project_id: seeded.project_id,
            source_id: Some(seeded.source_id),
            name: "kpi_revenue",
            sql: "SELECT sum(total) FROM orders",
            description: None,
            created_by: Some(seeded.owner_id),
        },
    )
    .await
    .unwrap() else {
        panic!("expected upsert to succeed");
    };
    assert_eq!(same_sql.id, first_id);
    assert!(same_sql.last_run_ok);
    assert_eq!(same_sql.last_run_id, Some(local_run_id));
    assert_eq!(
        same_sql.description.as_deref(),
        Some("Updated revenue description")
    );

    let UpsertSavedQueryOutcome::Upserted(changed_sql) = upsert_sql_query(
        &db,
        NewSavedQuery {
            id: Uuid::now_v7(),
            project_id: seeded.project_id,
            source_id: Some(seeded.source_id),
            name: "kpi_revenue",
            sql: "SELECT count(*) FROM orders",
            description: Some("Order count"),
            created_by: Some(seeded.owner_id),
        },
    )
    .await
    .unwrap() else {
        panic!("expected upsert to succeed");
    };
    assert_eq!(changed_sql.id, first_id);
    assert!(!changed_sql.last_run_ok);
    assert_eq!(changed_sql.last_run_id, None);
    assert_eq!(changed_sql.description.as_deref(), Some("Order count"));

    // Mark failed sets last_run_ok = false while keeping last_run_id.
    let failed = mark_run_result(&db, seeded.project_id, first_id, Some(local_run_id), false)
        .await
        .unwrap()
        .unwrap();
    assert!(!failed.last_run_ok);
    assert_eq!(failed.last_run_id, Some(local_run_id));
}
