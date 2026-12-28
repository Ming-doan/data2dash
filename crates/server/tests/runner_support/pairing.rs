//! A server with the real check of runners, the owner of a runner, and runners with real keys.

use std::time::Duration;

use axum::{
    Router,
    body::Body,
    http::{Method, Request, StatusCode, header},
};
use data2dash_protocol::{
    identity::{Base64, Challenge, Context, Login, Pairing, PairingCode, Proof, PublicKeys},
    version::Versions,
};
use data2dash_runner::{
    client::{Client, GaveUp, Status},
    connect::ServerAddress,
    credentials::StoredCredentials,
    identity::IdentityFiles,
};
use data2dash_server::{app, state::AppState};
use ed25519_dalek::SigningKey;
use futures_util::SinkExt;
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::{net::TcpListener, sync::watch, task::JoinHandle, time::timeout};
use tokio_tungstenite::{
    connect_async,
    tungstenite::{Message, client::IntoClientRequest},
};
use tokio_util::sync::{CancellationToken, DropGuard};
use uuid::Uuid;

use super::{
    PATIENCE, TestServer,
    browser::{Browser, next_event},
    client, doubling, identity, serve,
};
use crate::support::{self, folder::TestFolder};

/// A server whose public address is the one it listens on, as runners need it.
pub async fn start(db: PgPool) -> TestServer {
    start_with(db, |state| state).await
}

pub async fn start_with(db: PgPool, change: impl FnOnce(AppState) -> AppState) -> TestServer {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let public_url = format!("http://{}", listener.local_addr().unwrap());
    let config = support::config(&[("D2D_PUBLIC_URL", &public_url)]);
    let state = change(AppState::new(db, config));
    serve(state, Router::new(), listener).await
}

/// Somebody with an account who uses the web app.
pub struct Owner {
    pub account_id: Uuid,
    pub token: String,
    app: Router,
    origin: String,
}

impl Owner {
    pub async fn new(server: &TestServer) -> Self {
        let token = Uuid::now_v7().to_string();
        Self {
            account_id: support::accounts::sign_in(&server.state.db, &token).await,
            token,
            app: app::router(server.state.clone()),
            origin: server.state.config.public_origin.clone(),
        }
    }

    pub async fn request(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let body = body.map_or(Body::empty(), |body| Body::from(body.to_string()));
        let request = Request::builder()
            .method(method)
            .uri(format!("/api/v1/runners{path}"))
            .header(header::ORIGIN, &self.origin)
            .header(header::COOKIE, format!("d2d_session={}", self.token))
            .header(header::CONTENT_TYPE, "application/json")
            .body(body)
            .unwrap();
        let answer = support::send(&self.app, "198.51.100.1", request).await;
        let status = answer.status();
        let text = support::text(answer).await;
        let body = if text.is_empty() {
            Value::Null
        } else {
            serde_json::from_str(&text).unwrap()
        };
        (status, body)
    }

    /// Creates a runner and returns its ID and its code.
    pub async fn create(&self) -> (Uuid, PairingCode) {
        let name = json!({ "name": "Laptop" });
        let (status, body) = self.request(Method::POST, "", Some(name)).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let id = body["runner"]["id"].as_str().unwrap().parse().unwrap();
        (id, code(&body["pairing"]))
    }

    pub async fn list(&self) -> Vec<Value> {
        let (status, body) = self.request(Method::GET, "", None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body.as_array().unwrap().clone()
    }

    pub async fn revoke(&self, id: Uuid) -> StatusCode {
        let path = format!("/{id}");
        self.request(Method::DELETE, &path, None).await.0
    }
}

pub fn code(pairing: &Value) -> PairingCode {
    PairingCode::parse(pairing["code"].as_str().unwrap()).unwrap()
}

/// The real runner program without its `main`.
pub struct RealRunner {
    pub status: watch::Receiver<Status>,
    pub fingerprint: String,
    ended: JoinHandle<Result<(), GaveUp>>,
    _stop: DropGuard,
}

pub fn credentials(
    server: &TestServer,
    folder: &TestFolder,
    code: Option<&PairingCode>,
) -> StoredCredentials {
    let address = ServerAddress::parse(&format!("http://{}", server.address)).unwrap();
    let files = IdentityFiles::open(folder).unwrap();
    let code = code.map(PairingCode::to_string);
    StoredCredentials::load(&address, files, code.as_deref()).unwrap()
}

/// Starts a runner on a data folder, as a new start of the program does.
pub fn run(server: &TestServer, folder: &TestFolder, code: Option<&PairingCode>) -> RealRunner {
    let credentials = credentials(server, folder, code);
    let fingerprint = credentials.identity().public().fingerprint();
    let address = format!("http://{}", server.address);
    let client = Client {
        credentials: std::sync::Arc::new(credentials),
        ..client(&address, identity(), doubling())
    };
    let stop = CancellationToken::new();
    let (sender, status) = watch::channel(Status::Connecting);
    RealRunner {
        status,
        fingerprint,
        ended: tokio::spawn(client.run(sender, stop.clone())),
        _stop: stop.drop_guard(),
    }
}

impl RealRunner {
    pub async fn online(&mut self) {
        let online = self
            .status
            .wait_for(|status| matches!(status, Status::Online(_)));
        let status = timeout(PATIENCE, online).await;
        status.expect("the runner is online soon").unwrap();
    }

    /// Why the runner stopped by itself.
    pub async fn gave_up(self) -> GaveUp {
        let ended = timeout(PATIENCE, self.ended).await;
        ended.expect("the runner stops soon").unwrap().unwrap_err()
    }
}

/// A runner that a test plays by hand, so that it can also break the rules.
pub struct Hand {
    pub key: SigningKey,
    pub keys: PublicKeys,
    pub instance_id: Uuid,
}

pub struct Opened {
    pub socket: Browser,
    pub challenge: Challenge,
}

pub const VERSIONS: Versions = Versions { min: 1, max: 1 };

impl Hand {
    pub fn new() -> Self {
        let mut seed = [0; 32];
        getrandom::fill(&mut seed).unwrap();
        let key = SigningKey::from_bytes(&seed);
        Self {
            keys: PublicKeys::sign(&key, [7; 32]),
            key,
            instance_id: Uuid::now_v7(),
        }
    }

    pub fn pairing(&self, context: Context<'_>, code: &PairingCode) -> Proof {
        let code = code.clone();
        let pairing = Pairing::sign(&self.key, context, code, self.keys, self.instance_id);
        Proof::Pair(pairing)
    }

    pub fn login(&self, context: Context<'_>, runner_id: Uuid) -> Proof {
        Proof::Login(Login::sign(&self.key, context, runner_id, self.instance_id))
    }

    /// The decision of the server about an honest pairing.
    pub async fn pair(&self, server: &TestServer, code: &PairingCode) -> Value {
        let mut opened = Opened::new(server).await;
        let proof = self.pairing(opened.context(server), code);
        opened.decision(&proof).await
    }

    pub async fn log_in(&self, server: &TestServer, runner_id: Uuid) -> Value {
        let mut opened = Opened::new(server).await;
        let proof = self.login(opened.context(server), runner_id);
        opened.decision(&proof).await
    }
}

impl Opened {
    pub async fn new(server: &TestServer) -> Self {
        Self::with_software(server, "by hand").await
    }

    pub async fn with_software(server: &TestServer, software: &str) -> Self {
        Self::open(server, software, None).await
    }

    /// Comes from `address`, as a trusted proxy reports it.
    pub async fn from_address(server: &TestServer, address: &str) -> Self {
        Self::open(server, "by hand", Some(address)).await
    }

    async fn open(server: &TestServer, software: &str, address: Option<&str>) -> Self {
        let url = format!("ws://{}/ws/runner", server.address);
        let mut request = url.into_client_request().unwrap();
        if let Some(address) = address {
            let headers = request.headers_mut();
            headers.insert("x-forwarded-for", address.parse().unwrap());
        }
        let mut socket = connect_async(request).await.unwrap().0;
        let hello = json!({ "type": "hello", "versions": VERSIONS, "software": software });
        socket.send(Message::text(hello.to_string())).await.unwrap();
        let challenge = next_event(&mut socket).await;
        assert_eq!(challenge["type"], "auth");
        Self {
            socket,
            challenge: serde_json::from_value(challenge["data"].clone()).unwrap(),
        }
    }

    /// What an honest runner signs on this connection.
    pub fn context<'a>(&'a self, server: &'a TestServer) -> Context<'a> {
        context(&server.state.config.public_origin, &self.challenge.nonce)
    }

    /// `welcome` or `refused`. The ID of a pairing comes before and is checked.
    pub async fn decision(&mut self, proof: &Proof) -> Value {
        let message = json!({ "type": "auth", "data": proof });
        let message = Message::text(message.to_string());
        self.socket.send(message).await.unwrap();
        let answer = next_event(&mut self.socket).await;
        if answer["type"] != "auth" {
            return answer;
        }
        let mut decision = next_event(&mut self.socket).await;
        decision["runner_id"] = answer["data"]["runner_id"].clone();
        decision
    }
}

pub fn context<'a>(platform: &'a str, nonce: &'a Base64<32>) -> Context<'a> {
    Context {
        platform,
        versions: VERSIONS,
        nonce,
    }
}

/// Waits until the owner sees what the test expects of the only runner.
pub async fn until(owner: &Owner, expected: impl Fn(&Value) -> bool) -> Value {
    let mut last = Value::Null;
    let waiting = async {
        loop {
            last = owner.list().await.first().cloned().unwrap_or_default();
            if expected(&last) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    let reached = timeout(PATIENCE, waiting).await;
    assert!(reached.is_ok(), "still {last}");
    last
}
