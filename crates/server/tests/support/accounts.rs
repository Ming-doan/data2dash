//! A client for the account routes.

use std::sync::atomic::{AtomicU32, Ordering};

use axum::{
    Router,
    body::Body,
    http::{Method, Request, Response, StatusCode, header},
};
use data2dash_server::{app, state::AppState};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use uuid::Uuid;

use super::{PUBLIC_URL, mail};

pub const PASSWORD: &str = "a long test password";

/// An address that no other test uses, because they share Mailpit.
pub fn new_address() -> String {
    format!("u{}@example.com", Uuid::now_v7().simple())
}

/// The cookie of a session with this token, as the server names it behind `https`.
pub fn cookie(token: &str) -> String {
    format!("__Host-d2d_session={token}")
}

/// Puts an account with a session into the database, without the steps that lead there.
pub async fn sign_in(db: &PgPool, token: &str) -> Uuid {
    let user_id = Uuid::now_v7();
    sign_in_as(db, user_id, token).await;
    user_id
}

/// The same for an account that has an ID already, such as the owner of a runner.
pub async fn sign_in_as(db: &PgPool, user_id: Uuid, token: &str) {
    sqlx::query(
        "INSERT INTO users (id, email, email_verified_at) VALUES ($1, $2, now())
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(user_id)
    .bind(new_address())
    .execute(db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO sessions (id, user_id, token_hash, user_agent, expires_at)
         VALUES ($1, $2, $3, 'test', now() + interval '1 day')",
    )
    .bind(Uuid::now_v7())
    .bind(user_id)
    .bind(Sha256::digest(token.as_bytes()).to_vec())
    .execute(db)
    .await
    .unwrap();
}

pub struct Api {
    pub app: Router,
    pub state: AppState,
}

/// The address of each request is new, so that only tests of the limits meet them.
fn next_peer() -> String {
    static NEXT: AtomicU32 = AtomicU32::new(1);
    let number = NEXT.fetch_add(1, Ordering::Relaxed);
    // The range that is reserved for tests of network devices.
    std::net::Ipv4Addr::from_bits(u32::from_be_bytes([198, 18, 0, 0]) + number).to_string()
}

impl Api {
    pub fn new(db: PgPool) -> Self {
        Self::with(AppState::new(db, super::config(&[])))
    }

    pub fn with(state: AppState) -> Self {
        Self {
            app: app::router(state.clone()),
            state,
        }
    }

    /// A request as a page of the web app sends it.
    pub async fn request(
        &self,
        method: Method,
        path: &str,
        cookie: Option<&str>,
        body: Option<Value>,
    ) -> Response<Body> {
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::ORIGIN, PUBLIC_URL);
        if let Some(cookie) = cookie {
            request = request.header(header::COOKIE, cookie);
        }
        let body = match body {
            Some(body) => {
                request = request.header(header::CONTENT_TYPE, "application/json");
                Body::from(body.to_string())
            }
            None => Body::empty(),
        };
        super::send(&self.app, &next_peer(), request.body(body).unwrap()).await
    }

    /// Opens an address as a link or a redirect does: a `GET` without `Origin`.
    pub async fn navigate(&self, path: &str, cookie: &str) -> Response<Body> {
        let request = Request::get(path)
            .header(header::COOKIE, cookie)
            .body(Body::empty())
            .unwrap();
        super::send(&self.app, &next_peer(), request).await
    }

    pub async fn post(&self, path: &str, body: Value) -> Response<Body> {
        self.request(Method::POST, path, None, Some(body)).await
    }

    pub async fn get(&self, path: &str, cookie: &str) -> Response<Body> {
        self.request(Method::GET, path, Some(cookie), None).await
    }

    /// Waits for the work that answers did not wait for, such as sending email.
    pub async fn settled(&self) {
        self.state.connections.close();
        self.state.connections.wait().await;
        self.state.connections.reopen();
    }

    pub async fn register(&self, email: &str) {
        let body = json!({ "email": email });
        let answer = self.post("/api/v1/auth/register", body).await;
        assert_eq!(answer.status(), StatusCode::ACCEPTED);
        self.settled().await;
    }

    /// Follows the link of a confirmation email.
    pub async fn verify(&self, token: &str, password: &str) -> Response<Body> {
        let body = json!({ "token": token, "password": password });
        self.post("/api/v1/auth/verify", body).await
    }

    /// The token of the newest confirmation link in the inbox.
    pub async fn confirm_token(&self, email: &str) -> String {
        mail::inbox(email).await[0].token("verify")
    }

    /// Makes a confirmed account and leaves it without a session.
    pub async fn account(&self, email: &str, password: &str) {
        self.register(email).await;
        let token = self.confirm_token(email).await;
        let answer = self.verify(&token, password).await;
        assert_eq!(answer.status(), StatusCode::OK);
        let cookie = session_cookie(&answer);
        let out = self
            .request(Method::POST, "/api/v1/auth/logout", Some(&cookie), None)
            .await;
        assert_eq!(out.status(), StatusCode::NO_CONTENT);
    }

    pub async fn try_login(&self, email: &str, password: &str) -> Response<Body> {
        let body = json!({ "email": email, "password": password });
        self.post("/api/v1/auth/login", body).await
    }

    /// Logs in and returns the cookie of the session.
    pub async fn login(&self, email: &str, password: &str) -> String {
        let answer = self.try_login(email, password).await;
        assert_eq!(answer.status(), StatusCode::OK);
        session_cookie(&answer)
    }

    /// The token of the email that `forgot-password` sends.
    pub async fn reset_token(&self, email: &str) -> String {
        let body = json!({ "email": email });
        let answer = self.post("/api/v1/auth/forgot-password", body).await;
        assert_eq!(answer.status(), StatusCode::ACCEPTED);
        self.settled().await;
        mail::inbox(email).await[0].token("reset-password")
    }

    pub async fn is_logged_in(&self, cookie: &str) -> bool {
        let status = self.get("/api/v1/auth/me", cookie).await.status();
        assert!(matches!(status, StatusCode::OK | StatusCode::UNAUTHORIZED));
        status == StatusCode::OK
    }
}

/// `name=value` of the cookie that the answer sets.
pub fn session_cookie(response: &Response<Body>) -> String {
    let cookie = response.headers()[header::SET_COOKIE].to_str().unwrap();
    cookie.split(';').next().unwrap().to_owned()
}

/// The status and the error code of an answer.
pub async fn error(response: Response<Body>) -> (u16, String) {
    let status = response.status().as_u16();
    let body = super::json(response).await;
    (status, body["code"].as_str().unwrap().to_owned())
}
