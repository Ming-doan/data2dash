//! Proves to the server who this runner is, and pairs it before its first login.

use std::sync::{Arc, OnceLock};

use data2dash_protocol::{
    handshake::{AuthChannel, HandshakeError},
    identity::{
        Challenge, Context, InvalidPairingCode, Login, Paired, Pairing, PairingCode, Proof,
    },
    message::Hello,
};
use futures_util::future::BoxFuture;
use uuid::Uuid;

use crate::{
    connect::ServerAddress,
    identity::{FileError, Identity, IdentityFiles},
};

/// The server's half is `RunnerAuth` in `crates/server`.
pub trait Credentials: Send + Sync + 'static {
    fn authenticate<'a>(
        &'a self,
        hello: &'a Hello,
        channel: &'a mut AuthChannel<'_>,
    ) -> BoxFuture<'a, Result<(), CredentialsError>>;
}

#[derive(Debug, thiserror::Error)]
pub enum CredentialsError {
    #[error(transparent)]
    Handshake(#[from] HandshakeError),
    #[error(transparent)]
    File(#[from] FileError),
    #[error("this runner is not paired. Create a runner in the app and set D2D_PAIRING_CODE")]
    NotPaired,
    #[error("D2D_PAIRING_CODE is not valid: {0}")]
    InvalidCode(#[from] InvalidPairingCode),
    /// Quoted and cut, because the server may send any text.
    #[error(
        "D2D_SERVER_URL is {ours}, but the server says that its address is {theirs:?}. Use the \
         address from the app"
    )]
    OtherPlatform { ours: String, theirs: String },
}

/// The identity in the data folder.
pub struct StoredCredentials {
    /// What the runner signs as the platform, so that no other server can use the proof.
    platform: String,
    files: IdentityFiles,
    identity: Arc<Identity>,
    runner_id: OnceLock<Uuid>,
    code: Option<PairingCode>,
    instance_id: Uuid,
}

impl StoredCredentials {
    /// `code` is what the owner typed. A paired runner does not even read it, because the setting
    /// stays after the first start.
    pub fn load(
        server: &ServerAddress,
        files: IdentityFiles,
        code: Option<&str>,
    ) -> Result<Self, CredentialsError> {
        let identity = files.identity()?;
        let runner_id = files.runner_id(&identity)?;
        let code = match (runner_id, code) {
            (Some(_), _) => None,
            (None, Some(typed)) => Some(PairingCode::parse(typed)?),
            (None, None) => return Err(CredentialsError::NotPaired),
        };
        Ok(Self {
            platform: server.to_string(),
            files,
            identity: Arc::new(identity),
            runner_id: runner_id.map(OnceLock::from).unwrap_or_default(),
            code,
            instance_id: Uuid::now_v7(),
        })
    }

    pub fn identity(&self) -> &Identity {
        &self.identity
    }

    pub fn identity_arc(&self) -> Arc<Identity> {
        self.identity.clone()
    }

    /// Nothing before the pairing.
    pub fn runner_id(&self) -> Option<Uuid> {
        self.runner_id.get().copied()
    }

    async fn pair(
        &self,
        context: Context<'_>,
        channel: &mut AuthChannel<'_>,
    ) -> Result<(), CredentialsError> {
        let code = self.code.clone().ok_or(CredentialsError::NotPaired)?;
        let pairing = Pairing::sign(
            self.identity.signing_key(),
            context,
            code,
            *self.identity.public(),
            self.instance_id,
        );
        channel.send(&Proof::Pair(pairing)).await?;
        let Paired { runner_id } = channel.receive().await?;
        self.files.save_runner_id(&self.identity, runner_id)?;
        self.runner_id.get_or_init(|| runner_id);
        tracing::info!(%runner_id, "paired");
        Ok(())
    }
}

impl Credentials for StoredCredentials {
    fn authenticate<'a>(
        &'a self,
        hello: &'a Hello,
        channel: &'a mut AuthChannel<'_>,
    ) -> BoxFuture<'a, Result<(), CredentialsError>> {
        Box::pin(async {
            let challenge: Challenge = channel.receive().await?;
            if challenge.platform != self.platform {
                return Err(CredentialsError::OtherPlatform {
                    ours: self.platform.clone(),
                    theirs: challenge.platform.chars().take(200).collect(),
                });
            }
            let context = Context {
                platform: &self.platform,
                versions: hello.versions,
                nonce: &challenge.nonce,
            };
            let Some(runner_id) = self.runner_id() else {
                return self.pair(context, channel).await;
            };
            let key = self.identity.signing_key();
            let login = Login::sign(key, context, runner_id, self.instance_id);
            Ok(channel.send(&Proof::Login(login)).await?)
        })
    }
}
