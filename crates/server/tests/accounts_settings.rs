//! Personal settings persistence and full account deletion (DB cascade, sessions, runners).

mod runner_support;
mod support;

use std::time::Duration;

use axum::{
    Router,
    body::Body,
    http::{Method, Request, Response, StatusCode, header},
};
use data2dash_runner::client::Status;
use data2dash_server::app;
use futures_util::StreamExt;
use runner_support::pairing::{code, run, start_with};
use serde_json::{Value, json};
use sqlx::PgPool;
use support::{
    accounts::{Api, PASSWORD, error, new_address},
    folder::TestFolder,
    oauth::{self, count},
    provider::{FakeProvider, Person},
};
use tokio::{net::TcpStream, time::timeout};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async,
    tungstenite::{
        Message, client::IntoClientRequest, http::HeaderValue, protocol::frame::coding::CloseCode,
    },
};
use uuid::Uuid;

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

const PATIENCE: Duration = Duration::from_secs(5);

async fn connect_ws(server: &runner_support::TestServer, cookie: &str) -> Socket {
    let mut request = format!("ws://{}/ws/app", server.address)
        .into_client_request()
        .unwrap();
    let headers = request.headers_mut();
    headers.insert(
        "origin",
        HeaderValue::from_str(&server.state.config.public_origin).unwrap(),
    );
    headers.insert("cookie", HeaderValue::from_str(cookie).unwrap());
    connect_async(request).await.unwrap().0
}

async fn assert_session_ended(socket: &mut Socket) {
    let message = timeout(PATIENCE, socket.next())
        .await
        .expect("the socket closes");
    let Some(Ok(Message::Close(Some(close)))) = message else {
        panic!("not a close message: {message:?}");
    };
    assert_eq!(close.code, CloseCode::Policy);
    assert_eq!(close.reason.as_str(), "session ended");
}

async fn send_req(
    router: &Router,
    origin: &str,
    method: Method,
    path: &str,
    cookie: Option<&str>,
    body: Option<Value>,
) -> Response<Body> {
    let mut builder = Request::builder()
        .method(method)
        .uri(path)
        .header(header::ORIGIN, origin);
    if let Some(cookie) = cookie {
        builder = builder.header(header::COOKIE, cookie);
    }
    let body = match body {
        Some(value) => {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
            Body::from(value.to_string())
        }
        None => Body::empty(),
    };
    support::send(router, "198.51.100.1", builder.body(body).unwrap()).await
}

/// One row in every table that hangs on a source.
async fn add_source_data(db: &PgPool, project: Uuid, runner: Uuid) {
    let [source, schema, table] = [Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7()];
    sqlx::query(
        "INSERT INTO sources (id, project_id, runner_id, name, kind)
         VALUES ($1, $2, $3, 'Sales', 'postgres')",
    )
    .bind(source)
    .bind(project)
    .bind(runner)
    .execute(db)
    .await
    .unwrap();
    sqlx::query("INSERT INTO catalog_schemas (id, source_id) VALUES ($1, $2)")
        .bind(schema)
        .bind(source)
        .execute(db)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO catalog_tables (id, source_id, schema_id, name, kind)
         VALUES ($1, $2, $3, 'orders', 'table')",
    )
    .bind(table)
    .bind(source)
    .bind(schema)
    .execute(db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO catalog_columns (id, table_id, name, ordinal_position, data_type,
             canonical_type, nullable, is_primary_key, is_indexed)
         VALUES ($1, $2, 'id', 1, 'bigint', 'int64', false, true, true)",
    )
    .bind(Uuid::now_v7())
    .bind(table)
    .execute(db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO catalog_foreign_keys (id, source_id, from_table_id, constraint_name,
             from_columns, to_table, to_columns)
         VALUES ($1, $2, $3, 'orders_customer', '{customer_id}', 'customers', '{id}')",
    )
    .bind(Uuid::now_v7())
    .bind(source)
    .bind(table)
    .execute(db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO pending_secret_deletions (id, runner_id, source_id) VALUES ($1, $2, $3)",
    )
    .bind(Uuid::now_v7())
    .bind(runner)
    .bind(Uuid::now_v7())
    .execute(db)
    .await
    .unwrap();
}

#[sqlx::test]
async fn personal_settings_persist_and_follow_new_sessions(db: PgPool) {
    let api = Api::new(db);
    let email = new_address();
    api.account(&email, PASSWORD).await;
    let first_session = api.login(&email, PASSWORD).await;

    let initial = support::json(api.get("/api/v1/auth/me", &first_session).await).await;
    assert_eq!(initial["display_name"], json!(null));
    // Nothing chosen yet, so that the web app can keep the choice of the browser.
    assert_eq!(initial["language"], json!(null));
    assert_eq!(initial["theme"], json!(null));

    // Empty PATCH is a no-op returning current settings.
    let noop = api
        .request(
            Method::PATCH,
            "/api/v1/auth/me",
            Some(&first_session),
            Some(json!({})),
        )
        .await;
    assert_eq!(noop.status(), StatusCode::OK);
    assert_eq!(support::json(noop).await, initial);

    // A choice taken from a browser fills only what is missing.
    let other = new_address();
    api.account(&other, PASSWORD).await;
    let other_session = api.login(&other, PASSWORD).await;
    for (body, language, theme) in [
        (
            json!({ "only_if_unset": true, "theme": "dark" }),
            json!(null),
            "dark",
        ),
        (
            json!({ "only_if_unset": true, "language": "vi", "theme": "light" }),
            json!("vi"),
            "dark",
        ),
    ] {
        let res = api
            .request(
                Method::PATCH,
                "/api/v1/auth/me",
                Some(&other_session),
                Some(body),
            )
            .await;
        let saved = support::json(res).await;
        assert_eq!(
            (&saved["language"], &saved["theme"]),
            (&language, &json!(theme))
        );
    }

    // Invalid display name is refused.
    for bad in [&"a".repeat(81), "bad\nname", "bad\0name"] {
        let res = api
            .request(
                Method::PATCH,
                "/api/v1/auth/me",
                Some(&first_session),
                Some(json!({ "display_name": bad })),
            )
            .await;
        assert_eq!(error(res).await, (400, "display_name_invalid".into()));
    }

    // Update display_name (trimmed), language, and theme.
    let updated_res = api
        .request(
            Method::PATCH,
            "/api/v1/auth/me",
            Some(&first_session),
            Some(json!({
                "display_name": "  Ada Lovelace  ",
                "language": "vi",
                "theme": "dark"
            })),
        )
        .await;
    assert_eq!(updated_res.status(), StatusCode::OK);
    let updated = support::json(updated_res).await;
    assert_eq!(updated["display_name"], "Ada Lovelace");
    assert_eq!(updated["language"], "vi");
    assert_eq!(updated["theme"], "dark");

    // Logging in from a second browser/session returns the saved preferences immediately.
    let login_res = api.try_login(&email, PASSWORD).await;
    assert_eq!(login_res.status(), StatusCode::OK);
    let second_cookie = support::accounts::session_cookie(&login_res);
    assert_eq!(support::json(login_res).await, updated);

    let me_second = support::json(api.get("/api/v1/auth/me", &second_cookie).await).await;
    assert_eq!(me_second, updated);

    // A choice taken from a browser does not replace a saved one.
    let adopted = api
        .request(
            Method::PATCH,
            "/api/v1/auth/me",
            Some(&second_cookie),
            Some(json!({ "only_if_unset": true, "language": "en", "theme": "light" })),
        )
        .await;
    assert_eq!(support::json(adopted).await, updated);

    // Clearing display_name via blank string sets it back to null.
    let cleared = api
        .request(
            Method::PATCH,
            "/api/v1/auth/me",
            Some(&second_cookie),
            Some(json!({ "display_name": "   " })),
        )
        .await;
    assert_eq!(cleared.status(), StatusCode::OK);
    assert_eq!(support::json(cleared).await["display_name"], json!(null));
}

#[sqlx::test]
async fn deleting_account_requires_confirmation_and_removes_all_data_and_connections(db: PgPool) {
    let fake = FakeProvider::start().await;
    let server = start_with(db.clone(), |mut state| {
        state.accounts.use_providers_at(&fake.url);
        state
    })
    .await;
    let origin = server.state.config.public_origin.clone();
    let router = app::router(server.state.clone());

    let email = new_address();
    let reg = send_req(
        &router,
        &origin,
        Method::POST,
        "/api/v1/auth/register",
        None,
        Some(json!({ "email": email })),
    )
    .await;
    assert_eq!(reg.status(), StatusCode::ACCEPTED);
    let email_msg = support::mail::wait_for(&email).await;
    let confirm_token = email_msg
        .text
        .split("#token=")
        .nth(1)
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap()
        .to_owned();
    let verified = send_req(
        &router,
        &origin,
        Method::POST,
        "/api/v1/auth/verify",
        None,
        Some(json!({ "token": confirm_token, "password": PASSWORD })),
    )
    .await;
    assert_eq!(verified.status(), StatusCode::OK);

    let login = |router: &Router, origin: &str, email: &str| {
        let router = router.clone();
        let origin = origin.to_owned();
        let email = email.to_owned();
        async move {
            let res = send_req(
                &router,
                &origin,
                Method::POST,
                "/api/v1/auth/login",
                None,
                Some(json!({ "email": email, "password": PASSWORD })),
            )
            .await;
            assert_eq!(res.status(), StatusCode::OK);
            res.headers()[header::SET_COOKIE]
                .to_str()
                .unwrap()
                .split(';')
                .next()
                .unwrap()
                .to_owned()
        }
    };

    let session_a = login(&router, &origin, &email).await;
    let session_b = login(&router, &origin, &email).await;

    // Create project, OAuth identity, email reset token, and paired online runner.
    let project_res = send_req(
        &router,
        &origin,
        Method::POST,
        "/api/v1/projects",
        Some(&session_a),
        Some(json!({ "name": "Temp Project" })),
    )
    .await;
    assert_eq!(project_res.status(), StatusCode::CREATED);
    let project_id: Uuid = support::json(project_res).await["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();

    let user_id: Uuid = sqlx::query_scalar("SELECT id FROM users WHERE email = $1")
        .bind(&email)
        .fetch_one(&db)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO identities (id, user_id, provider, subject) VALUES ($1, $2, 'google', 'sub-1')",
    )
    .bind(Uuid::now_v7())
    .bind(user_id)
    .execute(&db)
    .await
    .unwrap();
    let forgot = send_req(
        &router,
        &origin,
        Method::POST,
        "/api/v1/auth/forgot-password",
        None,
        Some(json!({ "email": email })),
    )
    .await;
    assert_eq!(forgot.status(), StatusCode::ACCEPTED);
    let mut reset_created = false;
    for _ in 0..50 {
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM email_tokens WHERE user_id = $1 AND purpose = 'reset'",
        )
        .bind(user_id)
        .fetch_one(&db)
        .await
        .unwrap();
        if count > 0 {
            reset_created = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(reset_created, "reset token row was created");

    // Create and connect a real runner owned by this account.
    let runner_res = send_req(
        &router,
        &origin,
        Method::POST,
        "/api/v1/runners",
        Some(&session_a),
        Some(json!({ "name": "Laptop" })),
    )
    .await;
    assert_eq!(runner_res.status(), StatusCode::CREATED);
    let runner_body = support::json(runner_res).await;
    let runner_id: Uuid = runner_body["runner"]["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let pairing_code = code(&runner_body["pairing"]);

    let folder = TestFolder::new();
    let mut runner = run(&server, &folder, Some(&pairing_code));
    runner.online().await;
    assert!(server.state.runners.get(runner_id).is_some());

    add_source_data(&db, project_id, runner_id).await;

    // Open a live websocket on the second session.
    let mut socket_b = connect_ws(&server, &session_b).await;

    // Wrong email or missing/wrong password is rejected without deleting anything.
    let bad_email = send_req(
        &router,
        &origin,
        Method::DELETE,
        "/api/v1/auth/account",
        Some(&session_a),
        Some(json!({ "confirm_email": "other@example.com", "password": PASSWORD })),
    )
    .await;
    assert_eq!(
        error(bad_email).await,
        (400, "account_email_mismatch".into())
    );

    let missing_pw = send_req(
        &router,
        &origin,
        Method::DELETE,
        "/api/v1/auth/account",
        Some(&session_a),
        Some(json!({ "confirm_email": email })),
    )
    .await;
    assert_eq!(
        error(missing_pw).await,
        (403, "reauthentication_required".into())
    );

    let wrong_pw = send_req(
        &router,
        &origin,
        Method::DELETE,
        "/api/v1/auth/account",
        Some(&session_a),
        Some(json!({ "confirm_email": email, "password": "wrong password attempt" })),
    )
    .await;
    assert_eq!(error(wrong_pw).await, (400, "wrong_password".into()));
    assert_eq!(count(&db, "users").await, 1);

    // Valid deletion removes all user data, ends sessions/websockets, clears cookie, and cuts off runners.
    let deleted = send_req(
        &router,
        &origin,
        Method::DELETE,
        "/api/v1/auth/account",
        Some(&session_a),
        Some(json!({ "confirm_email": email.to_uppercase(), "password": PASSWORD })),
    )
    .await;
    assert_eq!(deleted.status(), StatusCode::NO_CONTENT);
    let cleared = deleted.headers()[header::SET_COOKIE].to_str().unwrap();
    assert!(cleared.starts_with("d2d_session=; "), "{cleared}");
    assert!(cleared.contains("Max-Age=0"), "{cleared}");

    assert_session_ended(&mut socket_b).await;
    for session in [&session_a, &session_b] {
        let me = send_req(
            &router,
            &origin,
            Method::GET,
            "/api/v1/auth/me",
            Some(session),
            None,
        )
        .await;
        assert_eq!(me.status(), StatusCode::UNAUTHORIZED);
    }
    assert!(server.state.runners.get(runner_id).is_none());
    let refused = timeout(
        PATIENCE,
        runner
            .status
            .wait_for(|status| matches!(status, Status::Refused(code) if code == "unauthorized")),
    )
    .await
    .expect("the runner is refused on reconnect")
    .unwrap();
    assert!(matches!(&*refused, Status::Refused(code) if code == "unauthorized"));

    for table in [
        "users",
        "sessions",
        "identities",
        "email_tokens",
        "oauth_flows",
        "projects",
        "runners",
        "sources",
        "catalog_schemas",
        "catalog_tables",
        "catalog_columns",
        "catalog_foreign_keys",
        "pending_secret_deletions",
    ] {
        assert_eq!(count(&db, table).await, 0, "table {table} should be empty");
    }
}

#[sqlx::test]
async fn deleting_an_account_without_a_password_needs_a_recent_login(db: PgPool) {
    let (api, fake) = oauth::setup(db.clone()).await;
    let email = new_address();
    let person = Person::new(&email);
    let old = oauth::login(&api, &fake, "google", &person).await;
    let old = old.session().to_owned();
    sqlx::query("UPDATE sessions SET created_at = created_at - interval '11 minutes'")
        .execute(&db)
        .await
        .unwrap();

    let delete = |session: String, confirm: String| {
        let api = &api;
        async move {
            api.request(
                Method::DELETE,
                "/api/v1/auth/account",
                Some(&session),
                Some(json!({ "confirm_email": confirm })),
            )
            .await
        }
    };

    let refused = delete(old, email.clone()).await;
    assert_eq!(
        error(refused).await,
        (403, "reauthentication_required".into())
    );
    assert_eq!(count(&db, "users").await, 1);

    // Logging in again is enough to continue.
    let again = oauth::login(&api, &fake, "google", &person).await;
    let session = again.session().to_owned();
    let bad = delete(session.clone(), "wrong@example.com".into()).await;
    assert_eq!(error(bad).await, (400, "account_email_mismatch".into()));

    let ok = delete(session, email).await;
    assert_eq!(ok.status(), StatusCode::NO_CONTENT);
    assert_eq!(count(&db, "users").await, 0);
    assert_eq!(count(&db, "identities").await, 0);
    assert_eq!(count(&db, "sessions").await, 0);
}
