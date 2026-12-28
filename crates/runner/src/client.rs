//! Keeps one connection to the server open, for as long as the runner runs.

use std::{sync::Arc, time::Duration};

use data2dash_protocol::{
    Connection, Handlers, Peer,
    handshake::{AuthChannel, HandshakeError, receive_welcome, send},
    limits::{HANDSHAKE_LIMIT, Timing},
    message::Hello,
    transport::{CloseReason, Transport},
    version::Versions,
};
use tokio::{
    sync::watch,
    time::{Instant, timeout},
};
use tokio_util::sync::CancellationToken;

use crate::{
    backoff::Backoff,
    connect::{ConnectError, Network, ServerAddress, open},
    credentials::Credentials,
};

/// Name lookup, proxy, TLS and the websocket together.
const CONNECT_LIMIT: Duration = Duration::from_secs(20);

pub struct Client {
    pub server: ServerAddress,
    pub network: Network,
    pub credentials: Arc<dyn Credentials>,
    /// Shared by all connections, so that repeated requests are recognised after a reconnect.
    pub handlers: Arc<Handlers>,
    pub timing: Timing,
    pub versions: Versions,
}

/// The state of the connection. `Online` holds the way to ask the server something.
#[derive(Clone)]
pub enum Status {
    Connecting,
    Online(Peer),
    /// The next try follows by itself.
    Offline,
    /// The code of `Refused`. The next try follows by itself.
    Refused(String),
}

#[derive(Debug, thiserror::Error)]
enum AttemptError {
    #[error(transparent)]
    Connect(#[from] ConnectError),
    #[error(transparent)]
    Handshake(#[from] HandshakeError),
    #[error("the server did not answer in time")]
    TimedOut,
}

impl Client {
    pub fn new(
        server: ServerAddress,
        network: Network,
        credentials: impl Credentials,
        handlers: Handlers,
    ) -> Self {
        Self {
            server,
            network,
            credentials: Arc::new(credentials),
            handlers: Arc::new(handlers),
            timing: Timing::default(),
            versions: Versions::SUPPORTED,
        }
    }

    /// Connects, and connects again after each loss, until `stop` is cancelled.
    pub async fn run(self, status: watch::Sender<Status>, stop: CancellationToken) {
        let mut backoff = Backoff::new();
        loop {
            status.send_replace(Status::Connecting);
            let attempt = tokio::select! {
                attempt = self.connect() => attempt,
                () = stop.cancelled() => return,
            };
            match attempt {
                Ok((peer, connection)) => {
                    tracing::info!(server = %self.server, version = peer.version(), "online");
                    status.send_replace(Status::Online(peer.clone()));
                    let since = Instant::now();
                    let mut running = std::pin::pin!(connection.run());
                    let ended = tokio::select! {
                        ended = &mut running => ended,
                        () = stop.cancelled() => {
                            peer.close(CloseReason::new(CloseReason::STOPPING, "runner stops"));
                            running.await;
                            return;
                        }
                    };
                    tracing::warn!(reason = %ended, "the connection ended");
                    status.send_replace(Status::Offline);
                    backoff.connected_for(since.elapsed());
                }
                Err(AttemptError::Handshake(HandshakeError::Refused(refused))) => {
                    tracing::error!(code = ?refused.code, "the server refused this runner");
                    status.send_replace(Status::Refused(refused.code));
                    backoff.slow_down();
                }
                Err(error) => {
                    tracing::warn!(%error, "cannot connect");
                    status.send_replace(Status::Offline);
                }
            }
            tokio::select! {
                () = tokio::time::sleep(backoff.next()) => {}
                () = stop.cancelled() => return,
            }
        }
    }

    async fn connect(&self) -> Result<(Peer, Connection), AttemptError> {
        let mut transport = timeout(CONNECT_LIMIT, open(&self.server, &self.network))
            .await
            .map_err(|_| AttemptError::TimedOut)??;
        let version = timeout(HANDSHAKE_LIMIT, self.introduce(&mut transport))
            .await
            .map_err(|_| AttemptError::TimedOut)??;
        let handlers = self.handlers.clone();
        Ok(Peer::new(transport, version, handlers, self.timing))
    }

    async fn introduce(&self, transport: &mut Transport) -> Result<u32, HandshakeError> {
        let hello = Hello {
            versions: self.versions,
            software: env!("CARGO_PKG_VERSION").into(),
        };
        send(transport, &hello).await?;
        self.credentials
            .authenticate(&mut AuthChannel::new(transport))
            .await?;
        Ok(receive_welcome(transport).await?.version)
    }
}
