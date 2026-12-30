//! Verifies every project endpoint and every WebSocket message in the rights table against all
//! four roles: owner, editor, viewer, and stranger.

mod support;

use std::time::Duration;

use axum::{
    Router,
    body::Body,
    http::{Request, StatusCode, header},
};
use data2dash_server::{
    app,
    features::projects::{
        ProjectMembersChangedEvent, ProjectPermission, ProjectRole, allowed_project_recipients,
    },
    state::AppState,
};
use futures_util::StreamExt;
use serde_json::{Value, json};
use sqlx::PgPool;
use support::routes::{ROUTES, RouteAccess};
use tokio::{net::TcpStream, time::timeout};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async,
    tungstenite::{Message, client::IntoClientRequest, http::HeaderValue},
};
use uuid::Uuid;

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

const PATIENCE: Duration = Duration::from_secs(2);

struct Actors {
    owner_id: Uuid,
    owner_cookie: String,
    editor_id: Uuid,
    editor_cookie: String,
    editor_member_id: Uuid,
    viewer_id: Uuid,
    viewer_cookie: String,
    viewer_member_id: Uuid,
    stranger_id: Uuid,
    stranger_cookie: String,
}

async fn setup_actors(db: &PgPool) -> Actors {
    let owner_token = Uuid::now_v7().to_string();
    let editor_token = Uuid::now_v7().to_string();
    let viewer_token = Uuid::now_v7().to_string();
    let stranger_token = Uuid::now_v7().to_string();

    let owner_id = support::accounts::sign_in(db, &owner_token).await;
    let editor_id = support::accounts::sign_in(db, &editor_token).await;
    let viewer_id = support::accounts::sign_in(db, &viewer_token).await;
    let stranger_id = support::accounts::sign_in(db, &stranger_token).await;

    Actors {
        owner_id,
        owner_cookie: support::accounts::cookie(&owner_token),
        editor_id,
        editor_cookie: support::accounts::cookie(&editor_token),
        editor_member_id: Uuid::now_v7(),
        viewer_id,
        viewer_cookie: support::accounts::cookie(&viewer_token),
        viewer_member_id: Uuid::now_v7(),
        stranger_id,
        stranger_cookie: support::accounts::cookie(&stranger_token),
    }
}

async fn add_member(db: &PgPool, member_id: Uuid, project_id: Uuid, user_id: Uuid, role: &str) {
    sqlx::query(
        "INSERT INTO project_members (id, project_id, user_id, role) VALUES ($1, $2, $3, $4)",
    )
    .bind(member_id)
    .bind(project_id)
    .bind(user_id)
    .bind(role)
    .execute(db)
    .await
    .unwrap();
}

async fn seed_source_and_catalog(
    db: &PgPool,
    project_id: Uuid,
    owner_id: Uuid,
) -> (Uuid, Uuid, Uuid) {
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
    .bind(vec![1_u8; 32])
    .bind(vec![2_u8; 32])
    .bind(vec![3_u8; 32])
    .bind(vec![4_u8; 64])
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
    let schema_id = Uuid::now_v7();
    let table_id = Uuid::now_v7();
    let column_id = Uuid::now_v7();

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
    sqlx::query("INSERT INTO catalog_schemas (id, source_id) VALUES ($1, $2)")
        .bind(schema_id)
        .bind(source_id)
        .execute(db)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO catalog_tables (id, source_id, schema_id, name, kind)
         VALUES ($1, $2, $3, 'orders', 'table')",
    )
    .bind(table_id)
    .bind(source_id)
    .bind(schema_id)
    .execute(db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO catalog_columns (id, table_id, name, ordinal_position, data_type,
             canonical_type, nullable, is_primary_key, is_indexed)
         VALUES ($1, $2, 'id', 1, 'bigint', 'int64', false, true, true)",
    )
    .bind(column_id)
    .bind(table_id)
    .execute(db)
    .await
    .unwrap();

    (source_id, table_id, column_id)
}

async fn send_api(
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
    let res = support::send(app, peer, builder.body(req_body).unwrap()).await;
    let status = res.status();
    let text = support::text(res).await;
    let json = if text.is_empty() {
        Value::Null
    } else {
        serde_json::from_str(&text).unwrap_or(Value::String(text))
    };
    (status, json)
}

fn payload_for(method: &str, path: &str, project_name: &str) -> Option<Value> {
    match (method, path) {
        ("PATCH", "/api/v1/projects/{id}") => Some(json!({ "name": project_name })),
        ("DELETE", "/api/v1/projects/{id}") => Some(json!({ "confirm_name": "Wrong Name" })),
        ("PATCH", "/api/v1/projects/{project_id}/members/{member_id}") => {
            Some(json!({ "role": "viewer" }))
        }
        ("POST", "/api/v1/projects/{project_id}/invitations") => Some(json!({
            "email": "not-an-email",
            "role": "viewer"
        })),
        ("POST", "/api/v1/projects/{project_id}/sources/test") => Some(json!({
            "kind": "postgres",
            "config": {}
        })),
        ("POST", "/api/v1/projects/{project_id}/sources") => Some(json!({
            "name": "Bad",
            "kind": "postgres",
            "config": {}
        })),
        ("PATCH", "/api/v1/projects/{project_id}/sources/{source_id}") => Some(json!({})),
        ("POST", "/api/v1/projects/{project_id}/sources/{source_id}/tables/{table_id}/rows") => {
            Some(json!({}))
        }
        ("POST", "/api/v1/projects/{project_id}/files") => {
            Some(json!({ "name": "orders.csv", "size": 10 }))
        }
        ("POST", "/api/v1/projects/{project_id}/files/{file_id}/preview")
        | ("POST", "/api/v1/projects/{project_id}/files/{file_id}/import") => Some(json!({})),
        ("POST", "/api/v1/projects/{project_id}/sources/oauth/{provider}/start") => {
            Some(json!({ "kind": "google_sheets" }))
        }
        ("POST", "/api/v1/projects/{project_id}/sources/{source_id}/test") => Some(json!({})),
        ("PUT", "/api/v1/projects/{project_id}/sources/{source_id}/selection") => Some(json!({})),
        ("PATCH", "/api/v1/projects/{project_id}/sources/{source_id}/tables/{table_id}") => {
            Some(json!({ "description": "Orders table" }))
        }
        ("PATCH", "/api/v1/projects/{project_id}/sources/{source_id}/columns/{column_id}") => {
            Some(json!({ "description": "Order ID" }))
        }
        ("POST", "/api/v1/projects/{project_id}/query-runs") => {
            Some(json!({ "source_id": Uuid::nil(), "sql": "SELECT 1" }))
        }
        ("POST", "/api/v1/projects/{project_id}/saved-queries") => {
            Some(json!({ "name": "rights_query", "sql": "SELECT 1" }))
        }
        ("PATCH", "/api/v1/projects/{project_id}/saved-queries/{query_id}") => {
            Some(json!({ "description": "Updated description" }))
        }
        ("POST", "/api/v1/projects/{project_id}/chats") => Some(json!({ "title": "Rights Chat" })),
        ("POST", "/api/v1/projects/{project_id}/chats/{chat_id}/messages") => {
            Some(json!({ "text": "Show orders count" }))
        }
        _ => None,
    }
}

#[sqlx::test]
async fn every_project_endpoint_matches_the_rights_table(db: PgPool) {
    let actors = setup_actors(&db).await;
    let state = support::state(db.clone());
    let app = app::router(state);

    let mut peer_index = 0usize;
    let mut next_peer = || {
        let peer = format!("198.51.100.{}", (peer_index % 250) + 1);
        peer_index += 1;
        peer
    };

    let (status, created) = send_api(
        &app,
        &next_peer(),
        "POST",
        "/api/v1/projects",
        &actors.owner_cookie,
        Some(json!({ "name": "Rights Matrix Project" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let project_id: Uuid = created["id"].as_str().unwrap().parse().unwrap();

    add_member(
        &db,
        actors.editor_member_id,
        project_id,
        actors.editor_id,
        "editor",
    )
    .await;
    add_member(
        &db,
        actors.viewer_member_id,
        project_id,
        actors.viewer_id,
        "viewer",
    )
    .await;

    let (source_id, table_id, column_id) =
        seed_source_and_catalog(&db, project_id, actors.owner_id).await;

    let run_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO query_runs (
             id, project_id, source_id, started_by, sql, state, timeout_secs, finished_at
         )
         VALUES ($1, $2, $3, $4, 'SELECT 1', 'succeeded', 30, now())",
    )
    .bind(run_id)
    .bind(project_id)
    .bind(source_id)
    .bind(actors.editor_id)
    .execute(&db)
    .await
    .unwrap();

    let saved_query_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO saved_queries (id, project_id, source_id, name, sql, created_by)
         VALUES ($1, $2, $3, 'existing_rights_query', 'SELECT 1', $4)",
    )
    .bind(saved_query_id)
    .bind(project_id)
    .bind(source_id)
    .bind(actors.owner_id)
    .execute(&db)
    .await
    .unwrap();

    let dashboard_id = Uuid::now_v7();
    let chat_id = Uuid::now_v7();
    let turn_id = Uuid::now_v7();
    let chat_result_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO dashboards (id, project_id, title, created_by)
         VALUES ($1, $2, 'Rights Dashboard', $3)",
    )
    .bind(dashboard_id)
    .bind(project_id)
    .bind(actors.owner_id)
    .execute(&db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO chats (id, project_id, dashboard_id, created_by)
         VALUES ($1, $2, $3, $4)",
    )
    .bind(chat_id)
    .bind(project_id)
    .bind(dashboard_id)
    .bind(actors.owner_id)
    .execute(&db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO chat_turns (id, chat_id, user_id, status, prompt, position)
         VALUES ($1, $2, $3, 'failed', 'Show orders', 0)",
    )
    .bind(turn_id)
    .bind(chat_id)
    .bind(actors.owner_id)
    .execute(&db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO chat_results (id, turn_id, kind, title, spec, columns, rows, row_count)
         VALUES ($1, $2, 'table', 'Orders', '{\"kind\":\"table\",\"columns\":[\"id\"]}'::jsonb, '[]'::jsonb, '[]'::jsonb, 0)",
    )
    .bind(chat_result_id)
    .bind(turn_id)
    .execute(&db)
    .await
    .unwrap();

    for &(method, template, access) in ROUTES {
        let RouteAccess::Project(permission) = access else {
            continue;
        };

        // Ensure destructive or leaving calls target disposable rows when allowed.
        let invitation_id = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO project_invitations
                 (id, project_id, invited_by, email, role, token_hash, expires_at)
             VALUES ($1, $2, $3, $4, 'viewer', $5, now() + interval '7 days')
             ON CONFLICT (project_id, email) DO UPDATE SET id = excluded.id",
        )
        .bind(invitation_id)
        .bind(project_id)
        .bind(actors.owner_id)
        .bind("pending-matrix@example.com")
        .bind(Uuid::now_v7().as_bytes().repeat(2))
        .execute(&db)
        .await
        .unwrap();

        let target_member_id = Uuid::now_v7();
        let temp_user = Uuid::now_v7();
        if template == "/api/v1/projects/{project_id}/members/{member_id}" && method == "DELETE" {
            let temp_token = Uuid::now_v7().to_string();
            support::accounts::sign_in_as(&db, temp_user, &temp_token).await;
            add_member(&db, target_member_id, project_id, temp_user, "viewer").await;
        }
        let member_param = if template == "/api/v1/projects/{project_id}/members/{member_id}"
            && method == "DELETE"
        {
            target_member_id
        } else {
            actors.viewer_member_id
        };

        let target_source_id = if template == "/api/v1/projects/{project_id}/sources/{source_id}"
            && method == "DELETE"
        {
            let disposable = Uuid::now_v7();
            let runner_id: Uuid =
                sqlx::query_scalar("SELECT runner_id FROM projects WHERE id = $1")
                    .bind(project_id)
                    .fetch_one(&db)
                    .await
                    .unwrap();
            sqlx::query(
                "INSERT INTO sources (id, project_id, runner_id, name, kind)
                 VALUES ($1, $2, $3, 'Disposable', 'postgres')",
            )
            .bind(disposable)
            .bind(project_id)
            .bind(runner_id)
            .execute(&db)
            .await
            .unwrap();
            disposable
        } else {
            source_id
        };

        let path = template
            .replace("{id}", &project_id.to_string())
            .replace("{project_id}", &project_id.to_string())
            .replace("{member_id}", &member_param.to_string())
            .replace("{invitation_id}", &invitation_id.to_string())
            .replace("{source_id}", &target_source_id.to_string())
            .replace("{table_id}", &table_id.to_string())
            .replace("{column_id}", &column_id.to_string())
            .replace("{file_id}", &Uuid::now_v7().to_string())
            .replace("{provider}", "google")
            .replace("{run_id}", &run_id.to_string())
            .replace("{query_id}", &saved_query_id.to_string())
            .replace("{chat_id}", &chat_id.to_string())
            .replace("{turn_id}", &turn_id.to_string())
            .replace("{result_id}", &chat_result_id.to_string())
            .replace("{index}", "0");
        // A search without its text is a bad request, which says nothing about the rights.
        let path = if template == "/api/v1/projects/{project_id}/catalog-search" {
            format!("{path}?search=orders")
        } else {
            path
        };
        let mut body = payload_for(method, template, "Rights Matrix Project");
        if template == "/api/v1/projects/{project_id}/query-runs" && method == "POST" {
            body = Some(json!({ "source_id": source_id, "sql": "SELECT 1" }));
        }

        // 1. Stranger always receives 404 not_found.
        let stranger_peer = next_peer();
        let (stranger_status, stranger_body) = send_api(
            &app,
            &stranger_peer,
            method,
            &path,
            &actors.stranger_cookie,
            body.clone(),
        )
        .await;
        assert_eq!(
            (stranger_status, stranger_body["code"].as_str()),
            (StatusCode::NOT_FOUND, Some("not_found")),
            "stranger on {method} {template}"
        );

        // 2. Owner, Editor, Viewer must match `role.allows(permission)`.
        // Run Viewer and Editor before Owner for destructive routes, and restore membership after Leave.
        let checks = [
            (ProjectRole::Viewer, &actors.viewer_cookie),
            (ProjectRole::Editor, &actors.editor_cookie),
            (ProjectRole::Owner, &actors.owner_cookie),
        ];

        for (role, cookie) in checks {
            let role_path = if template == "/api/v1/projects/{project_id}/saved-queries/{query_id}"
                && method == "DELETE"
                && role.allows(permission)
            {
                let disposable_query_id = Uuid::now_v7();
                let disposable_name = format!("disposable_{}", role.as_str());
                sqlx::query(
                    "INSERT INTO saved_queries (id, project_id, source_id, name, sql, created_by)
                     VALUES ($1, $2, $3, $4, 'SELECT 1', $5)",
                )
                .bind(disposable_query_id)
                .bind(project_id)
                .bind(source_id)
                .bind(disposable_name)
                .bind(actors.owner_id)
                .execute(&db)
                .await
                .unwrap();
                path.replace(
                    &saved_query_id.to_string(),
                    &disposable_query_id.to_string(),
                )
            } else if template == "/api/v1/projects/{project_id}/chats/{chat_id}"
                && method == "DELETE"
                && role.allows(permission)
            {
                let disp_dash = Uuid::now_v7();
                let disp_chat = Uuid::now_v7();
                sqlx::query(
                    "INSERT INTO dashboards (id, project_id, title, created_by)
                     VALUES ($1, $2, 'Disposable Chat', $3)",
                )
                .bind(disp_dash)
                .bind(project_id)
                .bind(actors.owner_id)
                .execute(&db)
                .await
                .unwrap();
                sqlx::query(
                    "INSERT INTO chats (id, project_id, dashboard_id, created_by)
                     VALUES ($1, $2, $3, $4)",
                )
                .bind(disp_chat)
                .bind(project_id)
                .bind(disp_dash)
                .bind(actors.owner_id)
                .execute(&db)
                .await
                .unwrap();
                path.replace(&chat_id.to_string(), &disp_chat.to_string())
            } else {
                path.clone()
            };
            let role_peer = next_peer();
            let (status, resp_body) =
                send_api(&app, &role_peer, method, &role_path, cookie, body.clone()).await;
            if role.allows(permission) {
                assert!(
                    !matches!(
                        status,
                        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN | StatusCode::NOT_FOUND
                    ),
                    "{role:?} should be allowed on {method} {template}, got {status} {resp_body}"
                );
                // Re-insert member if they left so subsequent checks remain valid.
                if template == "/api/v1/projects/{project_id}/leave" && method == "POST" {
                    let (member_id, user_id) = match role {
                        ProjectRole::Editor => (actors.editor_member_id, actors.editor_id),
                        ProjectRole::Viewer => (actors.viewer_member_id, actors.viewer_id),
                        ProjectRole::Owner => unreachable!(),
                    };
                    add_member(&db, member_id, project_id, user_id, role.as_str()).await;
                }
                if template == "/api/v1/projects/{project_id}/members/{member_id}"
                    && method == "PATCH"
                    && member_param == actors.viewer_member_id
                {
                    // Restore viewer role after owner tests PATCH on viewer_member_id.
                    sqlx::query("UPDATE project_members SET role = 'viewer' WHERE id = $1")
                        .bind(actors.viewer_member_id)
                        .execute(&db)
                        .await
                        .unwrap();
                }
            } else {
                assert_eq!(
                    (status, resp_body["code"].as_str()),
                    (StatusCode::FORBIDDEN, Some("forbidden")),
                    "{role:?} should get 403 on {method} {template}"
                );
            }
        }
    }
}

async fn connect_ws(server: &support::Server, cookie: &str) -> Socket {
    let mut request = format!("ws://{}/ws/app", server.address)
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert("origin", HeaderValue::from_static(support::PUBLIC_URL));
    request
        .headers_mut()
        .insert("cookie", HeaderValue::from_str(cookie).unwrap());
    connect_async(request).await.unwrap().0
}

async fn next_ws_json(socket: &mut Socket) -> Option<Value> {
    while let Ok(Some(Ok(msg))) = timeout(Duration::from_millis(250), socket.next()).await {
        if let Message::Text(text) = msg {
            let parsed: Value = serde_json::from_str(&text).unwrap();
            if parsed["type"] != "heartbeat" {
                return Some(parsed);
            }
        }
    }
    None
}

#[sqlx::test]
async fn every_websocket_message_matches_the_rights_table(db: PgPool) {
    let actors = setup_actors(&db).await;
    let state = AppState::new(db.clone(), support::config(&[]));
    let server = support::start(state).await;

    let project_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO projects (id, owner_id, name, gradient_seed)
         VALUES ($1, $2, 'WS Rights', '0123456789abcdef0123456789abcdef')",
    )
    .bind(project_id)
    .bind(actors.owner_id)
    .execute(&db)
    .await
    .unwrap();
    add_member(&db, Uuid::now_v7(), project_id, actors.owner_id, "owner").await;
    add_member(
        &db,
        actors.editor_member_id,
        project_id,
        actors.editor_id,
        "editor",
    )
    .await;
    add_member(
        &db,
        actors.viewer_member_id,
        project_id,
        actors.viewer_id,
        "viewer",
    )
    .await;

    let mut owner_ws = connect_ws(&server, &actors.owner_cookie).await;
    let mut editor_ws = connect_ws(&server, &actors.editor_cookie).await;
    let mut viewer_ws = connect_ws(&server, &actors.viewer_cookie).await;
    let mut stranger_ws = connect_ws(&server, &actors.stranger_cookie).await;

    // 1. Check `allowed_project_recipients` across every permission in the table.
    let candidates = [
        actors.owner_id,
        actors.editor_id,
        actors.viewer_id,
        actors.stranger_id,
    ];
    for &perm in ProjectPermission::ALL {
        let recipients = allowed_project_recipients(&db, project_id, &candidates, perm)
            .await
            .unwrap();
        assert_eq!(
            recipients.contains(&actors.owner_id),
            ProjectRole::Owner.allows(perm)
        );
        assert_eq!(
            recipients.contains(&actors.editor_id),
            ProjectRole::Editor.allows(perm)
        );
        assert_eq!(
            recipients.contains(&actors.viewer_id),
            ProjectRole::Viewer.allows(perm)
        );
        assert!(!recipients.contains(&actors.stranger_id));
    }

    // 2. `source_discovery` (BrowseSources -> Owner + Editor only, NOT Viewer or Stranger).
    let discovery_event = json!({
        "type": "source_discovery",
        "project_id": project_id,
        "source_id": Uuid::now_v7(),
        "status": "running",
        "tables_discovered": 5
    });
    server
        .state
        .live
        .publish_project(
            &db,
            project_id,
            ProjectPermission::BrowseSources,
            &discovery_event,
        )
        .await;

    assert_eq!(
        timeout(PATIENCE, next_ws_json(&mut owner_ws))
            .await
            .unwrap()
            .unwrap()["type"],
        "source_discovery"
    );
    assert_eq!(
        timeout(PATIENCE, next_ws_json(&mut editor_ws))
            .await
            .unwrap()
            .unwrap()["type"],
        "source_discovery"
    );
    assert!(next_ws_json(&mut viewer_ws).await.is_none());
    assert!(next_ws_json(&mut stranger_ws).await.is_none());

    // 3. `project_members_changed` (ViewProject -> Owner + Editor + Viewer, NOT Stranger).
    server
        .state
        .live
        .publish_project(
            &db,
            project_id,
            ProjectPermission::ViewProject,
            &ProjectMembersChangedEvent { project_id },
        )
        .await;

    assert_eq!(
        timeout(PATIENCE, next_ws_json(&mut owner_ws))
            .await
            .unwrap()
            .unwrap()["type"],
        "project_members_changed"
    );
    assert_eq!(
        timeout(PATIENCE, next_ws_json(&mut editor_ws))
            .await
            .unwrap()
            .unwrap()["type"],
        "project_members_changed"
    );
    assert_eq!(
        timeout(PATIENCE, next_ws_json(&mut viewer_ws))
            .await
            .unwrap()
            .unwrap()["type"],
        "project_members_changed"
    );
    assert!(next_ws_json(&mut stranger_ws).await.is_none());

    // 4. `query_run_changed` (RunQueries -> Owner + Editor only, NOT Viewer or Stranger).
    let query_event = json!({
        "type": "query_run_changed",
        "project_id": project_id,
        "run_id": Uuid::now_v7(),
        "state": "running",
        "position": null,
        "rows_ready": 0
    });
    server
        .state
        .live
        .publish_project(&db, project_id, ProjectPermission::RunQueries, &query_event)
        .await;

    assert_eq!(
        timeout(PATIENCE, next_ws_json(&mut owner_ws))
            .await
            .unwrap()
            .unwrap()["type"],
        "query_run_changed"
    );
    assert_eq!(
        timeout(PATIENCE, next_ws_json(&mut editor_ws))
            .await
            .unwrap()
            .unwrap()["type"],
        "query_run_changed"
    );
    assert!(next_ws_json(&mut viewer_ws).await.is_none());
    assert!(next_ws_json(&mut stranger_ws).await.is_none());

    // 5. Account-scoped `runner_status` reaches only the owner.
    server.state.live.publish(
        actors.owner_id,
        &json!({ "type": "runner_status", "runner_id": Uuid::now_v7(), "status": "online" }),
    );
    assert_eq!(
        timeout(PATIENCE, next_ws_json(&mut owner_ws))
            .await
            .unwrap()
            .unwrap()["type"],
        "runner_status"
    );
    assert!(next_ws_json(&mut editor_ws).await.is_none());
    assert!(next_ws_json(&mut viewer_ws).await.is_none());
    assert!(next_ws_json(&mut stranger_ws).await.is_none());

    server.state.shutdown.cancel();
    let _ = timeout(PATIENCE, server.stopped).await;
}
