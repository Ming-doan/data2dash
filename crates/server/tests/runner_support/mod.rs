//! A server that accepts test runners, and the runners. Not every test file uses every helper.
#![allow(dead_code)]

use std::{net::SocketAddr, time::Duration};

use axum::Router;
use data2dash_protocol::{
    Failure, Handlers, Never, Peer, Request,
    handshake::AuthChannel,
    limits::Timing,
    message::{Hello, refusal},
};
use data2dash_runner::{
    client::{Client, Status},
    connect::{Network, ProxySettings, ServerAddress, Trust},
    credentials::{Credentials, CredentialsError},
};
use data2dash_server::{
    app, features,
    features::runners::{AuthError, Authenticated, RunnerAuth, RunnerIdentity, Runners, Sighting},
    http::client_ip::ClientIp,
    state::AppState,
};
use futures_util::future::BoxFuture;
use rustls::RootCertStore;
use serde::{Deserialize, Serialize};
use sqlx::{PgPool, postgres::PgPoolOptions};
use tokio::{net::TcpListener, sync::watch, task::JoinHandle, time::timeout};
use tokio_util::sync::{CancellationToken, DropGuard};
use uuid::Uuid;

use crate::support;

pub mod net;
pub mod pairing;

pub const PATIENCE: Duration = Duration::from_secs(10);
pub const MINUTE: Duration = Duration::from_secs(60);
/// So that tests notice a dead connection in less than a second.
pub const FAST: Timing = Timing {
    heartbeat: Duration::from_millis(200),
    silence: Duration::from_millis(700),
};

pub fn identity() -> RunnerIdentity {
    RunnerIdentity {
        runner_id: Uuid::now_v7(),
        account_id: Uuid::now_v7(),
    }
}

/// Accepts the runner that solves a sum and says who it is. Real servers never contain this.
struct TestAuth;

#[derive(Serialize, Deserialize)]
struct Answer {
    sum: u32,
    runner_id: Uuid,
    account_id: Uuid,
}

impl RunnerAuth for TestAuth {
    fn authenticate<'a>(
        &'a self,
        _hello: &'a Hello,
        _address: ClientIp,
        channel: &'a mut AuthChannel<'_>,
    ) -> BoxFuture<'a, Result<Authenticated, AuthError>> {
        Box::pin(async {
            channel.send(&[2, 3]).await?;
            let answer: Answer = channel.receive().await?;
            if answer.sum != 5 {
                return Err(AuthError::Refused(refusal::UNAUTHORIZED));
            }
            Ok(Authenticated {
                identity: RunnerIdentity {
                    runner_id: answer.runner_id,
                    account_id: answer.account_id,
                },
                instance_id: answer.runner_id,
            })
        })
    }

    fn seen<'a>(
        &'a self,
        _identity: RunnerIdentity,
        _sighting: Sighting<'a>,
    ) -> BoxFuture<'a, Result<bool, AuthError>> {
        Box::pin(async { Ok(true) })
    }
}

pub struct TestCredentials(pub RunnerIdentity);

impl Credentials for TestCredentials {
    fn authenticate<'a>(
        &'a self,
        _hello: &'a Hello,
        channel: &'a mut AuthChannel<'_>,
    ) -> BoxFuture<'a, Result<(), CredentialsError>> {
        Box::pin(async {
            let numbers: [u32; 2] = channel.receive().await?;
            let answer = Answer {
                sum: numbers.iter().sum(),
                runner_id: self.0.runner_id,
                account_id: self.0.account_id,
            };
            Ok(channel.send(&answer).await?)
        })
    }
}

pub fn test_runners() -> Runners {
    Runners::new(TestAuth)
}

/// These tests need no database.
pub fn no_database() -> PgPool {
    PgPoolOptions::new()
        .connect_lazy("postgres://unused.example.com/unused")
        .unwrap()
}

pub fn state(runners: Runners) -> AppState {
    state_on(no_database(), runners)
}

fn state_on(db: PgPool, runners: Runners) -> AppState {
    AppState {
        runners,
        ..support::state(db)
    }
}

pub struct TestServer {
    pub address: SocketAddr,
    pub state: AppState,
    task: JoinHandle<()>,
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Serves the real routes and `api`.
pub async fn serve(state: AppState, api: Router<AppState>, listener: TcpListener) -> TestServer {
    let routes = features::api(&state).merge(api);
    let app = app::assemble(state.clone(), routes);
    let app = app.into_make_service_with_connect_info::<SocketAddr>();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    TestServer {
        address,
        state,
        task,
    }
}

pub async fn start(runners: Runners) -> TestServer {
    start_with(runners, Router::new()).await
}

pub async fn start_with(runners: Runners, api: Router<AppState>) -> TestServer {
    start_on(no_database(), runners, api).await
}

/// With a database, which browsers need for their login.
pub async fn start_on(db: PgPool, runners: Runners, api: Router<AppState>) -> TestServer {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    serve(state_on(db, runners), api, listener).await
}

pub struct TestRunner {
    pub status: watch::Receiver<Status>,
    _stop: DropGuard,
}

pub fn client(server: &str, identity: RunnerIdentity, handlers: Handlers) -> Client {
    let network = Network {
        proxy: ProxySettings::default(),
        trust: Trust::only(RootCertStore::empty()),
    };
    let server = ServerAddress::parse(server).unwrap();
    Client {
        timing: FAST,
        ..Client::new(server, network, TestCredentials(identity), handlers)
    }
}

/// Runs a client until the result is dropped.
pub fn run(client: Client) -> TestRunner {
    let stop = CancellationToken::new();
    let (sender, status) = watch::channel(Status::Connecting);
    tokio::spawn(client.run(sender, stop.clone()));
    TestRunner {
        status,
        _stop: stop.drop_guard(),
    }
}

/// A runner that is online at `address`.
pub async fn connect(
    address: SocketAddr,
    identity: RunnerIdentity,
    handlers: Handlers,
) -> TestRunner {
    let mut runner = run(client(&format!("http://{address}"), identity, handlers));
    runner.online().await;
    runner
}

impl TestRunner {
    pub async fn online(&mut self) -> Peer {
        let status = self.until(|status| matches!(status, Status::Online(_)));
        match status.await {
            Status::Online(peer) => peer,
            _ => unreachable!("this was waited for"),
        }
    }

    pub async fn until(&mut self, is_reached: impl FnMut(&Status) -> bool) -> Status {
        let status = timeout(PATIENCE, self.status.wait_for(is_reached)).await;
        status.expect("the status changes soon").unwrap().clone()
    }
}

/// Waits until the server knows the runner. The runner is online a moment before.
pub async fn known(state: &AppState, runner_id: Uuid) -> Peer {
    let known = async {
        loop {
            if let Some(peer) = state.runners.get(runner_id) {
                return peer;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    timeout(PATIENCE, known).await.expect("the runner is known")
}

pub mod browser {
    use futures_util::StreamExt;
    use serde_json::Value;
    use tokio::net::TcpStream;
    use tokio_tungstenite::{
        MaybeTlsStream, WebSocketStream, connect_async,
        tungstenite::{Message, client::IntoClientRequest, http::HeaderValue},
    };

    use super::*;

    pub type Browser = WebSocketStream<MaybeTlsStream<TcpStream>>;

    /// Opens `/ws/app` with a new session of the account.
    pub async fn open(server: &TestServer, account_id: Uuid) -> Browser {
        let token = Uuid::now_v7().to_string();
        support::accounts::sign_in_as(&server.state.db, account_id, &token).await;
        open_as(server, &token).await
    }

    /// Opens `/ws/app` with the session of this token.
    pub async fn open_as(server: &TestServer, token: &str) -> Browser {
        let config = &server.state.config;
        let cookie = if config.is_https() {
            support::accounts::cookie(token)
        } else {
            format!("d2d_session={token}")
        };
        let mut request = format!("ws://{}/ws/app", server.address)
            .into_client_request()
            .unwrap();
        let headers = request.headers_mut();
        let origin = HeaderValue::from_str(&config.public_origin).unwrap();
        headers.insert("origin", origin);
        headers.insert("cookie", HeaderValue::from_str(&cookie).unwrap());
        connect_async(request).await.unwrap().0
    }

    /// The next JSON message on a websocket.
    pub async fn next_event(socket: &mut Browser) -> Value {
        loop {
            let message = timeout(PATIENCE, socket.next()).await;
            if let Message::Text(text) = message.expect("it comes soon").unwrap().unwrap() {
                return serde_json::from_str(&text).unwrap();
            }
        }
    }
}

macro_rules! kind {
    ($name:ident, $kind:literal, $answer:ty) => {
        #[derive(Debug, Default, Serialize, Deserialize)]
        pub struct $name {
            pub value: u64,
        }

        impl Request for $name {
            const KIND: &'static str = $kind;
            type Event = Never;
            type Answer = $answer;

            fn idempotency_key(&self) -> Option<Uuid> {
                None
            }
        }
    };
}

kind!(Double, "test.double", u64);
kind!(Wait, "test.wait", ());
kind!(Flood, "test.flood", ());

pub fn doubling() -> Handlers {
    Handlers::new().on(async |request: Double, _| Ok::<_, Failure>(request.value * 2))
}

pub async fn double(state: &AppState, runner_id: Uuid, value: u64) -> u64 {
    let call = state.runners.call(runner_id, Double { value }, MINUTE);
    call.await.unwrap().answer().await.unwrap()
}
