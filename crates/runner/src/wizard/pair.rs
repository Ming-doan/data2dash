//! Pairing and platform-side revocation helpers using the runner's own Ed25519 identity.

use std::time::Duration;

use data2dash_protocol::{
    Peer,
    handshake::{AuthChannel, HandshakeError, receive_welcome, send},
    limits::{HANDSHAKE_LIMIT, Timing},
    message::{Hello, refusal},
    runners::RevokeSelf,
    transport::CloseReason,
    version::Versions,
};
use futures_util::future::BoxFuture;
use tokio::time::timeout;
use uuid::Uuid;

use crate::{
    connect::{Network, ProxySettings, ServerAddress, Trust, open},
    credentials::{Credentials, CredentialsError, StoredCredentials},
    identity::IdentityFiles,
    layout::DataLayout,
};

const CONNECT_LIMIT: Duration = Duration::from_secs(20);
const REVOKE_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PairSuccess {
    pub runner_id: Uuid,
    pub fingerprint: String,
}

#[derive(Debug, thiserror::Error)]
pub enum PairOutcomeError {
    #[error("the pairing code is wrong, was used already, or expired")]
    PairingCodeInvalid,
    #[error("this runner was revoked on the platform")]
    Revoked,
    #[error("this data folder was already paired with another code")]
    IdentityInUse,
    #[error("{0}")]
    Other(String),
}

pub trait PlatformClient: Send + Sync {
    fn pair_once(
        &self,
        server: ServerAddress,
        layout: DataLayout,
        code: String,
    ) -> BoxFuture<'_, Result<PairSuccess, PairOutcomeError>>;

    fn revoke_self(
        &self,
        server: ServerAddress,
        layout: DataLayout,
    ) -> BoxFuture<'_, Result<(), String>>;
}

pub struct LivePlatformClient;

impl PlatformClient for LivePlatformClient {
    fn pair_once(
        &self,
        server: ServerAddress,
        layout: DataLayout,
        code: String,
    ) -> BoxFuture<'_, Result<PairSuccess, PairOutcomeError>> {
        Box::pin(async move {
            let network = Network {
                proxy: ProxySettings::read(|name| std::env::var(name).ok())
                    .map_err(|e| PairOutcomeError::Other(e.to_string()))?,
                trust: Trust::system().map_err(|e| PairOutcomeError::Other(e.to_string()))?,
            };
            let files = IdentityFiles::open(layout.root())
                .map_err(|e| PairOutcomeError::Other(e.to_string()))?;
            let credentials = StoredCredentials::load(&server, files, Some(&code))
                .map_err(|e| PairOutcomeError::Other(e.to_string()))?;
            let fingerprint = credentials.identity().public().fingerprint();

            let (peer, conn) = connect_and_auth(&server, &network, &credentials).await?;
            let runner_id = credentials
                .runner_id()
                .ok_or_else(|| PairOutcomeError::Other("server did not return runner ID".into()))?;
            peer.close(CloseReason::new(CloseReason::STOPPING, "setup paired"));
            let _ = conn.run().await;
            Ok(PairSuccess {
                runner_id,
                fingerprint,
            })
        })
    }

    fn revoke_self(
        &self,
        server: ServerAddress,
        layout: DataLayout,
    ) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            let network = Network {
                proxy: ProxySettings::read(|name| std::env::var(name).ok())
                    .map_err(|e| e.to_string())?,
                trust: Trust::system().map_err(|e| e.to_string())?,
            };
            let files = IdentityFiles::open(layout.root()).map_err(|e| e.to_string())?;
            let credentials = match StoredCredentials::load(&server, files, None) {
                Ok(creds) => creds,
                Err(CredentialsError::NotPaired) => return Ok(()),
                Err(err) => return Err(err.to_string()),
            };

            let (peer, conn) = match connect_and_auth(&server, &network, &credentials).await {
                Ok(pair) => pair,
                Err(PairOutcomeError::Revoked) => return Ok(()),
                Err(err) => return Err(err.to_string()),
            };

            let conn_task = tokio::spawn(conn.run());
            let call = peer
                .call(RevokeSelf, REVOKE_TIMEOUT)
                .await
                .map_err(|e| e.to_string())?;
            let res = call.answer().await;
            peer.close(CloseReason::new(CloseReason::STOPPING, "runner pruned"));
            let _ = conn_task.await;
            res.map_err(|e| e.to_string())
        })
    }
}

async fn connect_and_auth(
    server: &ServerAddress,
    network: &Network,
    credentials: &StoredCredentials,
) -> Result<(Peer, data2dash_protocol::Connection), PairOutcomeError> {
    let mut transport = timeout(CONNECT_LIMIT, open(server, network))
        .await
        .map_err(|_| PairOutcomeError::Other("timed out connecting to server".to_owned()))?
        .map_err(|e| PairOutcomeError::Other(e.to_string()))?;

    let version = timeout(HANDSHAKE_LIMIT, async {
        let hello = Hello {
            versions: Versions::SUPPORTED,
            software: env!("CARGO_PKG_VERSION").into(),
        };
        send(&mut transport, &hello)
            .await
            .map_err(|e| PairOutcomeError::Other(e.to_string()))?;
        credentials
            .authenticate(&hello, &mut AuthChannel::new(&mut transport))
            .await
            .map_err(map_credentials_error)?;
        let welcome = receive_welcome(&mut transport)
            .await
            .map_err(map_handshake_error)?;
        Ok::<u32, PairOutcomeError>(welcome.version)
    })
    .await
    .map_err(|_| PairOutcomeError::Other("handshake timed out".to_owned()))??;

    let (peer, conn) = Peer::new(
        transport,
        version,
        std::sync::Arc::new(data2dash_protocol::Handlers::new()),
        Timing::default(),
    );
    Ok((peer, conn))
}

fn map_credentials_error(err: CredentialsError) -> PairOutcomeError {
    match err {
        CredentialsError::Handshake(h) => map_handshake_error(h),
        other => PairOutcomeError::Other(other.to_string()),
    }
}

fn map_handshake_error(err: HandshakeError) -> PairOutcomeError {
    match err {
        HandshakeError::Refused(refused) => match refused.code.as_str() {
            refusal::PAIRING_CODE_INVALID => PairOutcomeError::PairingCodeInvalid,
            refusal::REVOKED => PairOutcomeError::Revoked,
            refusal::IDENTITY_IN_USE => PairOutcomeError::IdentityInUse,
            code => PairOutcomeError::Other(format!("server refused connection ({code})")),
        },
        other => PairOutcomeError::Other(other.to_string()),
    }
}
