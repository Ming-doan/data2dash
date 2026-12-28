//! The session cookie, the list of sessions, and what ends a session, also for websockets.

mod support;

use std::time::Duration;

use axum::http::{Method, StatusCode, header};
use data2dash_server::state::AppState;
use futures_util::StreamExt;
use serde_json::{Value, json};
use sqlx::PgPool;
use support::accounts::{Api, PASSWORD, error, new_address, session_cookie};
use tokio::{net::TcpStream, time::timeout};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async,
    tungstenite::{
        Error, Message, client::IntoClientRequest, http::HeaderValue,
        protocol::frame::coding::CloseCode,
    },
};

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

const PATIENCE: Duration = Duration::from_secs(5);
const NEW_PASSWORD: &str = "another long password";

async fn with_account(db: PgPool) -> (Api, String) {
    let api = Api::new(db);
    let email = new_address();
    api.account(&email, PASSWORD).await;
    (api, email)
}

async fn sessions(api: &Api, cookie: &str) -> Vec<Value> {
    let list = support::json(api.get("/api/v1/auth/sessions", cookie).await).await;
    list.as_array().unwrap().clone()
}

async fn connect(server: &support::Server, cookie: Option<&str>) -> Result<Socket, Error> {
    let mut request = format!("ws://{}/ws/app", server.address).into_client_request()?;
    let headers = request.headers_mut();
    headers.insert("origin", HeaderValue::from_static(support::PUBLIC_URL));
    if let Some(cookie) = cookie {
        headers.insert("cookie", HeaderValue::from_str(cookie).unwrap());
    }
    Ok(connect_async(request).await?.0)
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

async fn assert_still_open(socket: &mut Socket) {
    let message = timeout(Duration::from_millis(300), socket.next()).await;
    assert!(message.is_err(), "{message:?}");
}

#[sqlx::test]
async fn the_cookie_is_protected_and_the_database_has_only_a_hash(db: PgPool) {
    let (api, email) = with_account(db.clone()).await;

    let answer = api.try_login(&email, PASSWORD).await;
    let cookie = answer.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .to_owned();

    let (pair, attributes) = cookie.split_once("; ").unwrap();
    let (name, token) = pair.split_once('=').unwrap();
    assert_eq!(name, "__Host-d2d_session");
    assert_eq!(
        attributes,
        "Path=/; Max-Age=2592000; HttpOnly; Secure; SameSite=Lax"
    );
    assert_eq!(token.len(), 64);
    let (hash, days): (Vec<u8>, f64) = sqlx::query_as(
        "SELECT token_hash, extract(epoch FROM expires_at - created_at)::float8 / 86400
         FROM sessions",
    )
    .fetch_one(&db)
    .await
    .unwrap();
    assert_eq!(hash.len(), 32);
    assert_ne!(hash, token.as_bytes());
    assert_eq!(days, 30.0);
}

#[sqlx::test]
async fn plain_localhost_gets_a_secure_cookie_without_the_host_prefix(db: PgPool) {
    let config = support::config(&[("D2D_PUBLIC_URL", "http://localhost:8080")]);
    let api = Api::with(AppState::new(db.clone(), config));
    let email = new_address();
    sqlx::query(
        "INSERT INTO users (id, email, password_hash, email_verified_at)
         VALUES (gen_random_uuid(), $1, $2, now())",
    )
    .bind(&email)
    // The argon2id hash of `PASSWORD`, with small settings.
    .bind(small_hash())
    .execute(&db)
    .await
    .unwrap();

    let request = axum::http::Request::post("/api/v1/auth/login")
        .header("origin", "http://localhost:8080")
        .header("content-type", "application/json")
        .body(
            json!({ "email": email, "password": PASSWORD })
                .to_string()
                .into(),
        )
        .unwrap();
    let answer = support::send(&api.app, "198.51.100.1", request).await;

    assert_eq!(answer.status(), StatusCode::OK);
    let cookie = answer.headers()[header::SET_COOKIE].to_str().unwrap();
    assert!(cookie.starts_with("d2d_session="), "{cookie}");
    assert!(cookie.contains("; Secure;"), "{cookie}");
}

fn small_hash() -> String {
    use argon2::{Algorithm, Argon2, Params, PasswordHasher, Version};

    let params = Params::new(8, 1, 1, None).unwrap();
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password(PASSWORD.as_bytes())
        .unwrap()
        .to_string()
}

#[sqlx::test]
async fn use_renews_a_session_and_its_cookie(db: PgPool) {
    let (api, email) = with_account(db.clone()).await;
    let cookie = api.login(&email, PASSWORD).await;

    let fresh = api.get("/api/v1/auth/me", &cookie).await;
    assert!(!fresh.headers().contains_key(header::SET_COOKIE));

    sqlx::query(
        "UPDATE sessions SET last_used_at = now() - interval '2 hours',
             expires_at = now() + interval '1 day'",
    )
    .execute(&db)
    .await
    .unwrap();
    let renewed = api.get("/api/v1/auth/me", &cookie).await;

    assert_eq!(renewed.status(), StatusCode::OK);
    assert_eq!(session_cookie(&renewed), cookie);
    let days: f64 = sqlx::query_scalar(
        "SELECT extract(epoch FROM expires_at - now())::float8 / 86400 FROM sessions",
    )
    .fetch_one(&db)
    .await
    .unwrap();
    assert!(days > 29.9, "{days}");
}

#[sqlx::test]
async fn an_expired_or_unknown_session_is_refused(db: PgPool) {
    let (api, email) = with_account(db.clone()).await;
    let cookie = api.login(&email, PASSWORD).await;
    sqlx::query("UPDATE sessions SET expires_at = now()")
        .execute(&db)
        .await
        .unwrap();

    for cookie in [cookie.as_str(), "__Host-d2d_session=unknown", "other=1"] {
        let answer = api.get("/api/v1/auth/me", cookie).await;

        assert_eq!(error(answer).await, (401, "not_logged_in".into()));
    }
}

#[sqlx::test]
async fn logout_ends_the_session_at_once(db: PgPool) {
    let (api, email) = with_account(db).await;
    let cookie = api.login(&email, PASSWORD).await;
    let server = support::start(api.state.clone()).await;
    let mut socket = connect(&server, Some(&cookie)).await.unwrap();

    let answer = api
        .request(Method::POST, "/api/v1/auth/logout", Some(&cookie), None)
        .await;

    assert_eq!(answer.status(), StatusCode::NO_CONTENT);
    let cleared = answer.headers()[header::SET_COOKIE].to_str().unwrap();
    assert!(cleared.starts_with("__Host-d2d_session=; "), "{cleared}");
    assert!(cleared.contains("Max-Age=0"), "{cleared}");
    assert_session_ended(&mut socket).await;
    assert!(!api.is_logged_in(&cookie).await);
    let refused = connect(&server, Some(&cookie)).await;
    assert!(matches!(&refused, Err(Error::Http(response)) if response.status() == 401));
}

#[sqlx::test]
async fn sessions_are_listed_and_ended(db: PgPool) {
    let (api, email) = with_account(db.clone()).await;
    let phone = api.login(&email, PASSWORD).await;
    let laptop = api.login(&email, PASSWORD).await;
    let other_email = new_address();
    api.account(&other_email, PASSWORD).await;
    let stranger = api.login(&other_email, PASSWORD).await;

    let list = sessions(&api, &laptop).await;
    assert_eq!(list.len(), 2);
    let created = list[0]["created_at"].as_str().unwrap();
    assert!(created.contains('T') && created.ends_with('Z'), "{created}");
    let current: Vec<_> = list.iter().filter(|s| s["current"] == true).collect();
    let others: Vec<_> = list.iter().filter(|s| s["current"] == false).collect();
    assert_eq!((current.len(), others.len()), (1, 1));
    let phone_session = format!(
        "/api/v1/auth/sessions/{}",
        others[0]["id"].as_str().unwrap()
    );

    // Nobody ends a session of another account.
    let answer = api
        .request(Method::DELETE, &phone_session, Some(&stranger), None)
        .await;
    assert_eq!(error(answer).await, (404, "not_found".into()));
    assert!(api.is_logged_in(&phone).await);

    let answer = api
        .request(Method::DELETE, &phone_session, Some(&laptop), None)
        .await;
    assert_eq!(answer.status(), StatusCode::NO_CONTENT);
    assert!(!answer.headers().contains_key(header::SET_COOKIE));
    assert!(!api.is_logged_in(&phone).await);
    assert!(api.is_logged_in(&laptop).await);

    let phone = api.login(&email, PASSWORD).await;
    let answer = api
        .request(Method::DELETE, "/api/v1/auth/sessions", Some(&laptop), None)
        .await;
    assert_eq!(answer.status(), StatusCode::NO_CONTENT);
    assert!(!api.is_logged_in(&phone).await);
    assert!(api.is_logged_in(&laptop).await);
    assert!(api.is_logged_in(&stranger).await);
}

#[sqlx::test]
async fn ending_the_own_session_clears_the_cookie(db: PgPool) {
    let (api, email) = with_account(db.clone()).await;
    let cookie = api.login(&email, PASSWORD).await;
    let id = sessions(&api, &cookie).await[0]["id"].clone();
    let path = format!("/api/v1/auth/sessions/{}", id.as_str().unwrap());
    // Due for renewal, so the answer could send the old cookie again.
    sqlx::query("UPDATE sessions SET last_used_at = now() - interval '2 hours'")
        .execute(&db)
        .await
        .unwrap();

    let answer = api
        .request(Method::DELETE, &path, Some(&cookie), None)
        .await;

    assert_eq!(answer.status(), StatusCode::NO_CONTENT);
    let cookies: Vec<_> = answer
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .collect();
    assert_eq!(cookies.len(), 1);
    let cleared = cookies[0].to_str().unwrap();
    assert!(cleared.starts_with("__Host-d2d_session=; "), "{cleared}");
    assert!(cleared.contains("Max-Age=0"), "{cleared}");
    assert!(!api.is_logged_in(&cookie).await);
}

#[sqlx::test]
async fn a_changed_password_ends_all_other_sessions(db: PgPool) {
    let (api, email) = with_account(db).await;
    let other = api.login(&email, PASSWORD).await;
    let own = api.login(&email, PASSWORD).await;
    let reset_link = api.reset_token(&email).await;
    let server = support::start(api.state.clone()).await;
    let mut other_socket = connect(&server, Some(&other)).await.unwrap();
    let mut own_socket = connect(&server, Some(&own)).await.unwrap();
    let change = |current: &str| {
        let body = json!({ "current_password": current, "new_password": NEW_PASSWORD });
        api.request(
            Method::POST,
            "/api/v1/auth/password",
            Some(&own),
            Some(body),
        )
    };

    let wrong = change("a wrong password").await;
    assert_eq!(error(wrong).await, (400, "wrong_password".into()));
    assert!(api.is_logged_in(&other).await);

    assert_eq!(change(PASSWORD).await.status(), StatusCode::NO_CONTENT);

    assert_session_ended(&mut other_socket).await;
    assert_still_open(&mut own_socket).await;
    assert!(!api.is_logged_in(&other).await);
    assert!(api.is_logged_in(&own).await);
    let old = api.try_login(&email, PASSWORD).await;
    assert_eq!(old.status(), StatusCode::UNAUTHORIZED);
    api.login(&email, NEW_PASSWORD).await;
    // A link that was sent before the change is worthless.
    let body = json!({ "token": reset_link, "password": "a third long password" });
    let answer = api.post("/api/v1/auth/reset-password", body).await;
    assert_eq!(error(answer).await, (400, "link_invalid".into()));
}

#[sqlx::test]
async fn a_reset_password_ends_every_session(db: PgPool) {
    let (api, email) = with_account(db).await;
    let cookie = api.login(&email, PASSWORD).await;
    let token = api.reset_token(&email).await;
    let server = support::start(api.state.clone()).await;
    let mut socket = connect(&server, Some(&cookie)).await.unwrap();

    let body = json!({ "token": token, "password": NEW_PASSWORD });
    let answer = api.post("/api/v1/auth/reset-password", body).await;

    assert_eq!(answer.status(), StatusCode::NO_CONTENT);
    assert_session_ended(&mut socket).await;
    assert!(!api.is_logged_in(&cookie).await);
}

#[sqlx::test]
async fn a_websocket_needs_a_login_and_ends_when_the_session_expires(db: PgPool) {
    let (api, email) = with_account(db.clone()).await;
    let cookie = api.login(&email, PASSWORD).await;
    let server = support::start(api.state.clone()).await;

    let refused = connect(&server, None).await;
    assert!(matches!(&refused, Err(Error::Http(response)) if response.status() == 401));

    sqlx::query("UPDATE sessions SET expires_at = now() + interval '2 seconds'")
        .execute(&db)
        .await
        .unwrap();
    let mut socket = connect(&server, Some(&cookie)).await.unwrap();
    assert_still_open(&mut socket).await;
    assert_session_ended(&mut socket).await;
}

#[sqlx::test]
async fn one_account_has_a_limit_of_open_websockets(db: PgPool) {
    let config = support::config(&[("D2D_APP_SOCKETS_MAX_PER_ACCOUNT", "2")]);
    let api = Api::with(AppState::new(db, config));
    let (ada, eve) = (new_address(), new_address());
    api.account(&ada, PASSWORD).await;
    api.account(&eve, PASSWORD).await;
    // Two sessions of one account count together.
    let phone = api.login(&ada, PASSWORD).await;
    let laptop = api.login(&ada, PASSWORD).await;
    let other = api.login(&eve, PASSWORD).await;
    let server = support::start(api.state.clone()).await;

    let _first = connect(&server, Some(&phone)).await.unwrap();
    let _second = connect(&server, Some(&laptop)).await.unwrap();

    let refused = connect(&server, Some(&laptop)).await;
    let Err(Error::Http(response)) = refused else {
        panic!("the connection was not refused");
    };
    assert_eq!(response.status(), 429);
    let body: Value = serde_json::from_slice(response.body().as_ref().unwrap()).unwrap();
    assert_eq!(body["code"], "too_many_connections");
    assert!(connect(&server, Some(&other)).await.is_ok());
}
