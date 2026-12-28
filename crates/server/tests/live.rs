//! The `/ws/app` websocket.

mod support;

use std::time::Duration;

use data2dash_server::features::live::MAX_MESSAGE_BYTES;
use futures_util::{SinkExt, StreamExt};
use sqlx::PgPool;
use tokio::{net::TcpStream, time::timeout};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async,
    tungstenite::{
        Error, Message, client::IntoClientRequest, http::HeaderValue,
        protocol::frame::coding::CloseCode,
    },
};

type Client = WebSocketStream<MaybeTlsStream<TcpStream>>;

const PATIENCE: Duration = Duration::from_secs(5);

async fn connect(server: &support::Server, origin: Option<&str>) -> Result<Client, Error> {
    let mut request = format!("ws://{}/ws/app", server.address).into_client_request()?;
    if let Some(origin) = origin {
        request
            .headers_mut()
            .insert("origin", HeaderValue::from_str(origin).unwrap());
    }
    Ok(connect_async(request).await?.0)
}

#[sqlx::test]
async fn only_our_origin_may_connect(db: PgPool) {
    let server = support::start(support::state(db)).await;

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
    let server = support::start(support::state(db)).await;
    let mut client = connect(&server, Some(support::PUBLIC_URL)).await.unwrap();

    let large = "x".repeat(MAX_MESSAGE_BYTES + 1);
    client.send(Message::text(large)).await.unwrap();
    let answer = timeout(PATIENCE, client.next()).await.unwrap();

    assert!(!matches!(answer, Some(Ok(message)) if !message.is_close()));
}

#[sqlx::test]
async fn a_stop_closes_websockets_and_ends_the_server(db: PgPool) {
    let server = support::start(support::state(db)).await;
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
