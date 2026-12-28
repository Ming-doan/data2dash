//! Logs never contain cookies, passwords or authorization headers, not even at `trace`.
//! This file holds one test, because it sets the logger of the whole process.

mod support;

use std::sync::{Arc, Mutex};

use axum::{Json, routing::post};
use data2dash_server::{app, features, logging};
use serde::Deserialize;
use sqlx::{PgPool, postgres::PgConnectOptions};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};
use tracing_subscriber::{EnvFilter, util::SubscriberInitExt};

#[derive(Clone, Default)]
struct Output(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Output {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[derive(Deserialize)]
struct SignIn {
    #[allow(dead_code)]
    password: u32,
}

async fn exchange(address: std::net::SocketAddr, request: String) -> String {
    let mut stream = TcpStream::connect(address).await.unwrap();
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut answer = [0; 4096];
    let length = stream.read(&mut answer).await.unwrap();
    String::from_utf8_lossy(&answer[..length]).into_owned()
}

#[sqlx::test]
async fn secrets_never_reach_the_logs(db: PgPool) {
    let output = Output::default();
    let writer = output.clone();
    logging::subscriber(EnvFilter::new("trace"), move || writer.clone()).init();

    // A mistyped option in the database URL, which sqlx would quote in a warning.
    "postgres://db.example.com/data2dash?passwrod=secret-option"
        .parse::<PgConnectOptions>()
        .unwrap();

    // The password has the wrong type, so the rejection of the body quotes it.
    let (api, _) = features::routes().split_for_parts();
    let api = api.route("/api/v1/sign-in/{token}", post(async |_: Json<SignIn>| ()));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let sessions = db.clone();
    let app = app::assemble(support::state(db), api);
    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
    });

    support::accounts::sign_in(&sessions, "secret-session").await;
    let body = r#"{"password":"secret-password"}"#;
    let secret_headers = format!(
        "Cookie: session=secret-cookie; {}\r\n\
         Authorization: Bearer secret-authorization\r\n\
         X-Forwarded-For: secret-forwarded\r\n",
        support::accounts::cookie("secret-session")
    );
    let sign_in = exchange(
        address,
        format!(
            "POST /api/v1/sign-in/secret-path?password=secret-query HTTP/1.1\r\n\
             Host: localhost\r\n{secret_headers}Content-Type: application/json\r\n\
             Origin: {}\r\n\
             Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            support::PUBLIC_URL,
            body.len()
        ),
    )
    .await;
    let websocket = exchange(
        address,
        format!(
            "GET /ws/app HTTP/1.1\r\nHost: localhost\r\n{secret_headers}\
             Origin: {}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
             Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: AAAAAAAAAAAAAAAAAAAAAA==\r\n\r\n",
            support::PUBLIC_URL
        ),
    )
    .await;

    assert!(sign_in.starts_with("HTTP/1.1 422"), "{sign_in}");
    assert!(websocket.starts_with("HTTP/1.1 101"), "{websocket}");

    let logs = String::from_utf8(output.0.lock().unwrap().clone()).unwrap();
    assert!(
        logs.contains(r#""route":"/api/v1/sign-in/{token}""#),
        "{logs}"
    );
    assert!(logs.contains(r#""route":"/ws/app""#), "{logs}");
    assert!(!logs.contains("secret-"), "{logs}");
}
