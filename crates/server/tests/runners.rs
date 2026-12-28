//! The `/ws/runner` websocket with real runners and with broken ones.

mod runner_support;
mod support;

use std::{net::SocketAddr, time::Duration};

use axum::{Router, extract::State, routing::get};
use data2dash_protocol::{
    CallError, Handlers, Incoming, limits::MAX_FRAME_BYTES, transport::CloseReason,
    version::Versions,
};
use data2dash_runner::client::Status;
use data2dash_server::{
    error::ApiError,
    features::runners::{RefuseAll, RunnerIdentity},
    state::AppState,
};
use futures_util::{SinkExt, StreamExt};
use runner_support::{
    MINUTE, PATIENCE, TestServer, Wait, browser, client, connect, double, doubling, identity,
    known, run, start, start_on, start_with, test_runners,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    sync::mpsc,
    time::timeout,
};
use tokio_tungstenite::{
    connect_async,
    tungstenite::{Error, Message},
};

/// Reports when the work starts and when it has to stop.
fn waiting() -> (Handlers, mpsc::UnboundedReceiver<&'static str>) {
    let (notices, noticed) = mpsc::unbounded_channel();
    let handlers = Handlers::new().on(move |_: Wait, incoming: Incoming<Wait>| {
        let notices = notices.clone();
        async move {
            let _ = notices.send("started");
            incoming.stop().cancelled().await;
            let _ = notices.send("stopped");
            Ok(())
        }
    });
    (handlers, noticed)
}

async fn soon<T>(work: impl Future<Output = T>) -> T {
    timeout(PATIENCE, work).await.expect("it ends soon")
}

async fn next_event(browser: &mut browser::Browser) -> Value {
    loop {
        if let Message::Text(text) = soon(browser.next()).await.unwrap().unwrap() {
            return serde_json::from_str(&text).unwrap();
        }
    }
}

#[tokio::test]
async fn a_server_without_pairing_refuses_every_runner() {
    let server = start(data2dash_server::features::runners::Runners::new(RefuseAll)).await;
    let default = support::start(support::state(runner_support::no_database())).await;

    for address in [server.address, default.address] {
        let url = format!("http://{address}");
        let mut runner = run(client(&url, identity(), doubling()));
        let refused = runner
            .until(|status| matches!(status, Status::Refused(_) | Status::Online(_)))
            .await;
        assert!(matches!(refused, Status::Refused(code) if code == "unauthorized"));
    }
}

#[tokio::test]
async fn a_runner_answers_the_server() {
    let server = start(test_runners()).await;
    let identity = identity();
    let _runner = connect(server.address, identity, doubling()).await;
    known(&server.state, identity.runner_id).await;

    assert_eq!(double(&server.state, identity.runner_id, 21).await, 42);
}

/// Connects a runner of `owner` and takes it away again. Only the owner's browser hears of it.
async fn assert_only_the_owner_is_told(
    server: &TestServer,
    owner: RunnerIdentity,
    owners: &mut browser::Browser,
    strangers: &mut browser::Browser,
) {
    let status =
        |status| json!({ "type": "runner_status", "runner_id": owner.runner_id, "status": status });
    let runner = connect(server.address, owner, doubling()).await;
    assert_eq!(next_event(owners).await, status("online"));
    drop(runner);
    assert_eq!(next_event(owners).await, status("offline"));
    let quiet = timeout(Duration::from_millis(200), strangers.next()).await;
    assert!(quiet.is_err(), "another account got {quiet:?}");
}

#[sqlx::test]
async fn only_the_account_of_a_runner_sees_it_come_and_go(db: PgPool) {
    let server = start_on(db, test_runners(), Router::new()).await;
    let (ada, eve) = (identity(), identity());
    let mut adas = browser::open(&server, ada.account_id).await;
    let mut eves = browser::open(&server, eve.account_id).await;

    assert_only_the_owner_is_told(&server, ada, &mut adas, &mut eves).await;
    assert_only_the_owner_is_told(&server, eve, &mut eves, &mut adas).await;
}

#[sqlx::test]
async fn a_new_connection_replaces_the_old_one(db: PgPool) {
    let server = start_on(db, test_runners(), Router::new()).await;
    let identity = identity();
    let mut browser = browser::open(&server, identity.account_id).await;
    let (handlers, mut noticed) = waiting();
    let mut old = connect(server.address, identity, handlers).await;
    let peer = known(&server.state, identity.runner_id).await;
    let call = peer.call(Wait::default(), MINUTE).await.unwrap();
    assert_eq!(noticed.recv().await, Some("started"));

    let _new = connect(server.address, identity, doubling()).await;

    assert_eq!(soon(call.answer()).await, Err(CallError::Disconnected));
    old.until(|status| !matches!(status, Status::Online(_)))
        .await;
    assert_eq!(double(&server.state, identity.runner_id, 1).await, 2);
    assert_eq!(next_event(&mut browser).await["status"], "online");
    assert_eq!(next_event(&mut browser).await["status"], "online");
}

/// A route as a later feature writes it.
fn waiting_route(runner_id: uuid::Uuid) -> Router<AppState> {
    let handler = async move |State(state): State<AppState>| -> Result<(), ApiError> {
        let call = state.runners.call(runner_id, Wait::default(), MINUTE);
        Ok(call.await?.answer().await?)
    };
    Router::new().route("/api/v1/wait", get(handler))
}

async fn get_wait(address: SocketAddr) -> TcpStream {
    let mut browser = TcpStream::connect(address).await.unwrap();
    let request = "GET /api/v1/wait HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n";
    browser.write_all(request.as_bytes()).await.unwrap();
    browser
}

#[tokio::test]
async fn a_browser_that_leaves_stops_the_work_on_the_runner() {
    let identity = identity();
    let server = start_with(test_runners(), waiting_route(identity.runner_id)).await;
    let (handlers, mut noticed) = waiting();
    let _runner = connect(server.address, identity, handlers).await;
    known(&server.state, identity.runner_id).await;

    let browser = get_wait(server.address).await;
    assert_eq!(soon(noticed.recv()).await, Some("started"));
    drop(browser);

    assert_eq!(soon(noticed.recv()).await, Some("stopped"));
}

#[tokio::test]
async fn a_request_without_a_runner_fails_with_runner_offline() {
    let identity = identity();
    let server = start_with(test_runners(), waiting_route(identity.runner_id)).await;
    let answer = async || {
        let mut answer = String::new();
        let mut browser = get_wait(server.address).await;
        soon(browser.read_to_string(&mut answer)).await.unwrap();
        answer
    };
    let assert_offline = |answer: String| {
        assert!(answer.starts_with("HTTP/1.1 503"), "{answer}");
        assert!(answer.contains(r#""code":"runner_offline""#), "{answer}");
    };
    assert_offline(answer().await);

    let (handlers, mut noticed) = waiting();
    let runner = connect(server.address, identity, handlers).await;
    known(&server.state, identity.runner_id).await;
    let leave = async {
        assert_eq!(noticed.recv().await, Some("started"));
        drop(runner);
        assert_eq!(noticed.recv().await, Some("stopped"));
    };
    let (answer, ()) = tokio::join!(answer(), leave);
    assert_offline(answer);
}

type Socket = browser::Browser;

async fn socket(server: &TestServer) -> Socket {
    let url = format!("ws://{}/ws/runner", server.address);
    connect_async(url).await.unwrap().0
}

/// Goes through the handshake by hand and returns the decision of the server.
async fn introduce(socket: &mut Socket, hello: Value, identity: Value) -> Value {
    socket.send(Message::text(hello.to_string())).await.unwrap();
    let challenge = next_event(socket).await;
    assert_eq!(challenge, json!({ "type": "auth", "data": [2, 3] }));
    let answer = json!({ "type": "auth", "data": identity });
    let answer = Message::text(answer.to_string());
    socket.send(answer).await.unwrap();
    next_event(socket).await
}

#[sqlx::test]
async fn old_and_new_runners_are_served_or_asked_to_update(db: PgPool) {
    let versions = Versions { min: 4, max: 5 };
    let server = start_on(db, test_runners().with_versions(versions), Router::new()).await;
    let identity = identity();
    let mut browser = browser::open(&server, identity.account_id).await;
    let who = json!({
        "sum": 5, "runner_id": identity.runner_id, "account_id": identity.account_id
    });
    let decide = async |min: u32, max: u32| {
        let mut socket = socket(&server).await;
        let hello = json!({
            "type": "hello",
            "versions": { "min": min, "max": max, "beta": 9 },
            "software": "9.9.9",
            "from_the_future": true,
        });
        introduce(&mut socket, hello, who.clone()).await
    };
    let refused =
        |code| json!({ "type": "refused", "code": code, "versions": { "min": 4, "max": 5 } });

    assert_eq!(decide(4, 5).await["version"], 5);
    assert_eq!(decide(3, 4).await["version"], 4);
    assert_eq!(decide(5, 6).await["version"], 5);
    assert_eq!(decide(6, 7).await, refused("update_server"));
    assert_eq!(decide(2, 3).await, refused("update_runner"));

    let update_needed =
        async { while next_event(&mut browser).await["status"] != "update_needed" {} };
    soon(update_needed).await;
}

#[tokio::test]
async fn a_wrong_proof_is_refused() {
    let server = start(test_runners()).await;
    let mut socket = socket(&server).await;
    let hello = json!({ "type": "hello", "versions": { "min": 1, "max": 1 }, "software": "1" });
    let identity = identity();
    let who = json!({
        "sum": 6, "runner_id": identity.runner_id, "account_id": identity.account_id
    });

    let answer = introduce(&mut socket, hello, who).await;

    assert_eq!(answer["code"], "unauthorized");
    assert_eq!(close_code(&mut socket).await, CloseReason::REFUSED);
    assert!(server.state.runners.get(identity.runner_id).is_none());
}

/// Reads until the server closes the connection.
async fn close_code(socket: &mut Socket) -> u16 {
    loop {
        match soon(socket.next()).await {
            Some(Ok(Message::Close(Some(frame)))) => return frame.code.into(),
            Some(Ok(_)) => {}
            other => panic!("the server left without a close message: {other:?}"),
        }
    }
}

#[tokio::test]
async fn malformed_messages_close_the_connection_and_never_the_server() {
    let server = start(test_runners()).await;
    let hello = json!({ "type": "hello", "versions": { "min": 1, "max": 1 }, "software": "1" });
    let text = |text: &str| Message::text(text);
    let bad = [
        (text(""), 1002),
        (text("{\"type\":"), 1002),
        (text(r#"{"type":"cancel"}"#), 1002),
        (text(r#"{"type":"welcome","version":1}"#), 1002),
        (text(&"[".repeat(200_000)), 1002),
        (text(&" ".repeat(300_000)), 1002),
        (Message::binary(vec![1, 2, 3]), 1002),
        (Message::binary(vec![0; MAX_FRAME_BYTES + 1]), 1009),
    ];

    for (message, code) in bad {
        // As the first message, from somebody who is not a runner.
        let mut stranger = socket(&server).await;
        stranger.send(message.clone()).await.unwrap();
        assert_eq!(close_code(&mut stranger).await, code);

        // From an accepted runner.
        let mut runner = socket(&server).await;
        let identity = identity();
        let who = json!({
            "sum": 5, "runner_id": identity.runner_id, "account_id": identity.account_id
        });
        introduce(&mut runner, hello.clone(), who).await;
        runner.send(message).await.unwrap();
        let received = close_code(&mut runner).await;
        assert!([1002, 1009].contains(&received));
    }

    let identity = identity();
    let _runner = connect(server.address, identity, doubling()).await;
    known(&server.state, identity.runner_id).await;
    assert_eq!(double(&server.state, identity.runner_id, 2).await, 4);
}

#[tokio::test]
async fn a_stranger_who_says_nothing_is_disconnected() {
    let server = start(test_runners()).await;
    let mut socket = socket(&server).await;

    let code = timeout(Duration::from_secs(12), async {
        socket.next().await.unwrap().unwrap()
    });

    assert!(matches!(code.await, Ok(Message::Close(Some(frame))) if u16::from(frame.code) == 1002));
}

#[tokio::test]
async fn one_address_has_a_limit_of_runner_connections() {
    let config = support::config(&[("D2D_RUNNER_SOCKETS_MAX_PER_ADDRESS", "1")]);
    let state = AppState::new(runner_support::no_database(), config);
    let server = support::start(state).await;
    let url = format!("ws://{}/ws/runner", server.address);

    let _first = connect_async(&url).await.unwrap();
    let second = connect_async(&url).await;

    assert!(matches!(second, Err(Error::Http(response)) if response.status() == 429));
}

#[tokio::test]
async fn a_stop_of_the_server_closes_runner_connections() {
    let state = runner_support::state(test_runners());
    let server = support::start(state).await;
    let identity = identity();
    let mut runner = connect(server.address, identity, doubling()).await;
    known(&server.state, identity.runner_id).await;

    server.state.shutdown.cancel();

    soon(server.stopped).await.unwrap().unwrap();
    runner
        .until(|status| !matches!(status, Status::Online(_)))
        .await;
}
