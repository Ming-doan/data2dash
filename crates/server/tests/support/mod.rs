//! Helpers for integration tests. Each test takes its own database with `#[sqlx::test]`.
//! Not every test file uses every helper.
#![allow(dead_code)]

pub mod accounts;
pub mod folder;
pub mod mail;
pub mod oauth;
pub mod provider;
pub mod routes;

use std::net::SocketAddr;

use axum::{
    Router,
    body::{Body, to_bytes},
    extract::ConnectInfo,
    http::{Method, Request, Response},
};
use data2dash_server::{app, config::Config, features, state::AppState};
use serde_json::Value;
use sqlx::PgPool;
use tokio::{net::TcpListener, task::JoinHandle};
use tower::ServiceExt;

pub const PUBLIC_URL: &str = "https://data.example.com";

/// The settings of a test server, with `extra` variables on top of the required ones. All email
/// goes to Mailpit.
pub fn config(extra: &[(&str, &str)]) -> Config {
    let smtp_port = std::env::var("D2D_SMTP_PORT").unwrap_or_else(|_| "1025".into());
    Config::read(|name| {
        let required = [
            ("D2D_DATABASE_URL", "postgres://unused.example.com/unused"),
            ("D2D_PUBLIC_URL", PUBLIC_URL),
            ("D2D_SMTP_HOST", "127.0.0.1"),
            ("D2D_SMTP_PORT", smtp_port.as_str()),
            ("D2D_SMTP_TLS", "none"),
            ("D2D_SMTP_FROM", "Data2Dash <no-reply@example.com>"),
            ("D2D_SIGNUP", "open"),
        ];
        extra
            .iter()
            .chain(&required)
            .find(|(key, _)| *key == name)
            .map(|(_, value)| value.to_string())
    })
    .expect("test settings are valid")
}

pub fn state(db: PgPool) -> AppState {
    AppState::new(db, config(&[]))
}

/// Every operation of the API, as the OpenAPI document lists them.
pub fn operations() -> Vec<(Method, String)> {
    let document = serde_json::to_value(features::openapi()).unwrap();
    let mut operations = Vec::new();
    for (path, methods) in document["paths"].as_object().unwrap() {
        for method in methods.as_object().unwrap().keys() {
            let method = method.to_uppercase().parse().unwrap();
            operations.push((method, path.clone()));
        }
    }
    operations
}

/// Sends one request as if it came from `peer`.
pub async fn send(app: &Router, peer: &str, mut request: Request<Body>) -> Response<Body> {
    let peer = SocketAddr::new(peer.parse().unwrap(), 40000);
    request.extensions_mut().insert(ConnectInfo(peer));
    app.clone().oneshot(request).await.unwrap()
}

pub async fn get(app: &Router, path: &str) -> Response<Body> {
    let request = Request::get(path).body(Body::empty()).unwrap();
    send(app, "198.51.100.1", request).await
}

pub async fn text(response: Response<Body>) -> String {
    let body = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
    String::from_utf8(body.to_vec()).unwrap()
}

pub async fn json(response: Response<Body>) -> Value {
    serde_json::from_str(&text(response).await).expect("the body is JSON")
}

/// A running server on a free port.
pub struct Server {
    pub address: SocketAddr,
    pub state: AppState,
    pub stopped: JoinHandle<std::io::Result<()>>,
}

pub async fn start(state: AppState) -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let stopped = tokio::spawn(app::serve(listener, state.clone()));
    Server {
        address,
        state,
        stopped,
    }
}
