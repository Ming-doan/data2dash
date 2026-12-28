//! The `/ws/app` websocket.

mod support;

use std::time::Duration;

use data2dash_server::{features::live::MAX_MESSAGE_BYTES, state::AppState};
use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use sqlx::PgPool;
use tokio::{io::AsyncWriteExt, net::TcpStream, time::timeout};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async,
    tungstenite::{
        Error, Message, client::IntoClientRequest, http::HeaderValue,
        protocol::frame::coding::CloseCode,
    },
};

type Client = WebSocketStream<MaybeTlsStream<TcpStream>>;

const TOKEN: &str = "a-session-of-the-tests";

const PATIENCE: Duration = Duration::from_secs(5);

async fn connect(server: &support::Server, origin: Option<&str>) -> Result<Client, Error> {
    let mut request = format!("ws://{}/ws/app", server.address).into_client_request()?;
    let cookie = support::accounts::cookie(TOKEN);
    request
        .headers_mut()
        .insert("cookie", HeaderValue::from_str(&cookie).unwrap());
    if let Some(origin) = origin {
        request
            .headers_mut()
            .insert("origin", HeaderValue::from_str(origin).unwrap());
    }
    Ok(connect_async(request).await?.0)
}

/// A server with a logged-in user, whose cookie the connections of these tests send.
async fn start(db: PgPool, state: AppState) -> support::Server {
    support::accounts::sign_in(&db, TOKEN).await;
    support::start(state).await
}

#[sqlx::test]
async fn only_our_origin_may_connect(db: PgPool) {
    let server = start(db.clone(), support::state(db)).await;

    for origin in [None, Some("https://evil.example.com"), Some("null")] {
        let refused = connect(&server, origin).await;

        assert!(
            matches!(&refused, Err(Error::Http(response)) if response.status() == 403),
            "{origin:?}"
        );
    }
    assert!(connect(&server, Some(support::PUBLIC_URL)).await.is_ok());
}

#[sqlx::test]
async fn a_large_message_ends_the_connection(db: PgPool) {
    let server = start(db.clone(), support::state(db)).await;
    let mut client = connect(&server, Some(support::PUBLIC_URL)).await.unwrap();

    let large = "x".repeat(MAX_MESSAGE_BYTES + 1);
    client.send(Message::text(large)).await.unwrap();
    let answer = timeout(PATIENCE, client.next()).await.unwrap();

    assert!(!matches!(answer, Some(Ok(message)) if !message.is_close()));
}

#[sqlx::test]
async fn a_stop_closes_websockets_and_ends_the_server(db: PgPool) {
    let server = start(db.clone(), support::state(db)).await;
    let mut client = connect(&server, Some(support::PUBLIC_URL)).await.unwrap();

    server.state.shutdown.cancel();
    let answer = timeout(PATIENCE, client.next()).await.unwrap();

    assert!(matches!(
        answer,
        Some(Ok(Message::Close(Some(frame)))) if frame.code == CloseCode::Away
    ));
    timeout(PATIENCE, server.stopped)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

/// Limits of two connections in total and, unless `per_address` says otherwise, for one address.
async fn limited(db: PgPool, per_address: &str) -> support::Server {
    let config = support::config(&[
        ("D2D_APP_SOCKETS_MAX", "2"),
        ("D2D_APP_SOCKETS_MAX_PER_ADDRESS", per_address),
        ("D2D_TRUSTED_PROXIES", "127.0.0.1"),
    ]);
    start(db.clone(), AppState::new(db, config)).await
}

/// Connects as a visitor that the trusted proxy names.
async fn visit(server: &support::Server, address: &str) -> Result<Client, Error> {
    let mut request = format!("ws://{}/ws/app", server.address).into_client_request()?;
    let headers = request.headers_mut();
    headers.insert("origin", HeaderValue::from_static(support::PUBLIC_URL));
    let cookie = support::accounts::cookie(TOKEN);
    headers.insert("cookie", HeaderValue::from_str(&cookie).unwrap());
    headers.insert("x-forwarded-for", HeaderValue::from_str(address).unwrap());
    Ok(connect_async(request).await?.0)
}

/// The server frees a place shortly after the connection ends.
async fn visit_when_free(server: &support::Server, address: &str) -> Client {
    timeout(PATIENCE, async {
        loop {
            if let Ok(client) = visit(server, address).await {
                return client;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the place is free again")
}

fn assert_refused(answer: Result<Client, Error>, status: u16) {
    let Err(Error::Http(response)) = answer else {
        panic!("the connection was not refused");
    };
    assert_eq!(response.status(), status);
    let body: Value = serde_json::from_slice(response.body().as_ref().unwrap()).unwrap();
    assert_eq!(body["code"], "too_many_connections");
    assert_eq!(body["message_key"], "errors.too_many_connections");
}

#[sqlx::test]
async fn one_address_has_a_limit_of_its_own(db: PgPool) {
    let server = limited(db, "1").await;

    let _first = visit(&server, "203.0.113.1").await.unwrap();

    assert_refused(visit(&server, "203.0.113.1").await, 429);
    assert!(visit(&server, "203.0.113.2").await.is_ok());
}

#[sqlx::test]
async fn all_addresses_together_have_a_limit(db: PgPool) {
    let server = limited(db, "2").await;

    let _first = visit(&server, "203.0.113.1").await.unwrap();
    let _second = visit(&server, "203.0.113.2").await.unwrap();

    assert_refused(visit(&server, "203.0.113.3").await, 503);
}

#[sqlx::test]
async fn every_end_of_a_connection_frees_its_place(db: PgPool) {
    let server = limited(db, "1").await;
    let address = "203.0.113.1";

    // The browser says goodbye.
    let mut client = visit(&server, address).await.unwrap();
    client.close(None).await.unwrap();

    // The network is gone without a word.
    let client = visit_when_free(&server, address).await;
    drop(client);

    // The browser breaks a rule.
    let mut client = visit_when_free(&server, address).await;
    let large = "x".repeat(MAX_MESSAGE_BYTES + 1);
    client.send(Message::text(large)).await.unwrap();

    // The browser is gone before the upgrade is done. Another address has a place for sure.
    let address = "203.0.113.2";
    let mut stream = TcpStream::connect(server.address).await.unwrap();
    let cookie = support::accounts::cookie(TOKEN);
    let upgrade = format!(
        "GET /ws/app HTTP/1.1\r\nHost: localhost\r\nOrigin: {}\r\nCookie: {cookie}\r\n\
         X-Forwarded-For: {address}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
         Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: AAAAAAAAAAAAAAAAAAAAAA==\r\n\r\n",
        support::PUBLIC_URL
    );
    stream.write_all(upgrade.as_bytes()).await.unwrap();
    drop(stream);

    visit_when_free(&server, address).await;
}
