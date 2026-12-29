//! The check of each runner that connects. `docs/pairing.md` describes it.

use data2dash_protocol::{
    handshake::AuthChannel,
    identity::{Base64, Challenge, Context, Login, Paired, Pairing, Proof},
    message::{Hello, refusal},
};
use futures_util::future::BoxFuture;
use sqlx::PgPool;

use super::{
    attempts::Attempts,
    auth::{AuthError, Authenticated, RunnerAuth, RunnerIdentity, Sighting},
    queries,
};
use crate::http::client_ip::ClientIp;

/// Accepts the runners in the database, and new ones that have a pairing code.
pub struct PairedRunners {
    db: PgPool,
    /// The public origin of this server. Runners sign it.
    platform: String,
    attempts: Attempts,
}

impl PairedRunners {
    pub fn new(db: PgPool, platform: String) -> Self {
        Self {
            db,
            platform,
            attempts: Attempts::new(),
        }
    }

    async fn login(
        &self,
        login: &Login,
        context: Context<'_>,
    ) -> Result<RunnerIdentity, AuthError> {
        let unknown = || AuthError::Refused(refusal::UNAUTHORIZED);
        let runner = queries::find_paired(&self.db, login.runner_id)
            .await?
            .ok_or_else(unknown)?;
        login
            .verify(&runner.signing_key, context)
            .map_err(|_| unknown())?;
        // Only the runner itself learns that it was revoked.
        if runner.revoked {
            return Err(AuthError::Refused(refusal::REVOKED));
        }
        Ok(RunnerIdentity {
            runner_id: login.runner_id,
            account_id: runner.account_id,
        })
    }

    async fn pair(
        &self,
        pairing: &Pairing,
        context: Context<'_>,
        address: ClientIp,
    ) -> Result<RunnerIdentity, AuthError> {
        if !self.attempts.take(address) {
            return Err(AuthError::Refused(refusal::TOO_MANY_ATTEMPTS));
        }
        pairing
            .verify(context)
            .map_err(|_| AuthError::Refused(refusal::UNAUTHORIZED))?;

        let code_hash = pairing.code.hash();
        let paired = match queries::pair(&self.db, &code_hash, &pairing.keys).await {
            Err(sqlx::Error::Database(error)) if error.is_unique_violation() => {
                return Err(AuthError::Refused(refusal::IDENTITY_IN_USE));
            }
            paired => paired?,
        };
        if let Some(identity) = paired {
            tracing::info!(runner_id = %identity.runner_id, "a runner was paired");
            return Ok(identity);
        }
        // The runner may have used the code before and missed the answer.
        queries::find_pairing(&self.db, &code_hash, &pairing.keys)
            .await?
            .ok_or(AuthError::Refused(refusal::PAIRING_CODE_INVALID))
    }
}

impl RunnerAuth for PairedRunners {
    fn authenticate<'a>(
        &'a self,
        hello: &'a Hello,
        address: ClientIp,
        channel: &'a mut AuthChannel<'_>,
    ) -> BoxFuture<'a, Result<Authenticated, AuthError>> {
        Box::pin(async move {
            let mut nonce = Base64([0; 32]);
            getrandom::fill(&mut nonce.0).map_err(|_| AuthError::Unavailable)?;
            let challenge = Challenge {
                platform: self.platform.clone(),
                nonce,
            };
            channel.send(&challenge).await?;
            let context = Context {
                platform: &self.platform,
                versions: hello.versions,
                nonce: &nonce,
            };
            match channel.receive().await? {
                Proof::Login(login) => Ok(Authenticated {
                    identity: self.login(&login, context).await?,
                    instance_id: login.instance_id,
                }),
                Proof::Pair(pairing) => {
                    let identity = self.pair(&pairing, context, address).await?;
                    let runner_id = identity.runner_id;
                    channel.send(&Paired { runner_id }).await?;
                    Ok(Authenticated {
                        identity,
                        instance_id: pairing.instance_id,
                    })
                }
            }
        })
    }

    fn seen<'a>(
        &'a self,
        identity: RunnerIdentity,
        sighting: Sighting<'a>,
    ) -> BoxFuture<'a, Result<bool, AuthError>> {
        Box::pin(async move { Ok(queries::seen(&self.db, identity.runner_id, &sighting).await?) })
    }

    fn revoke(&self, identity: RunnerIdentity) -> BoxFuture<'_, Result<bool, AuthError>> {
        Box::pin(async move {
            Ok(queries::revoke(&self.db, identity.account_id, identity.runner_id).await?)
        })
    }
}

impl From<sqlx::Error> for AuthError {
    fn from(error: sqlx::Error) -> Self {
        tracing::error!(%error, "a runner could not be checked");
        Self::Unavailable
    }
}
