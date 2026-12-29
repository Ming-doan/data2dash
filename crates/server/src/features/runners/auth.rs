use data2dash_protocol::{
    handshake::{AuthChannel, HandshakeError},
    message::Hello,
};
use futures_util::future::BoxFuture;
use uuid::Uuid;

use crate::http::client_ip::ClientIp;

/// Who a runner has proved to be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RunnerIdentity {
    pub runner_id: Uuid,
    /// The one account that the runner belongs to.
    pub account_id: Uuid,
}

/// A runner program that has proved an identity.
#[derive(Clone, Copy, Debug)]
pub struct Authenticated {
    pub identity: RunnerIdentity,
    /// New at each start of the program. Two at the same time are two copies of one runner.
    pub instance_id: Uuid,
}

#[derive(Debug, thiserror::Error)]
pub enum AuthError {
    /// With a code of `message::refusal`. The log gets no more, because whoever is refused may
    /// have sent anything.
    #[error("the runner is refused: {0}")]
    Refused(&'static str),
    /// The check itself failed, for example because the database is down.
    #[error("the runner could not be checked")]
    Unavailable,
    #[error(transparent)]
    Handshake(#[from] HandshakeError),
}

/// What is remembered of a connection.
pub struct Sighting<'a> {
    pub software: &'a str,
    pub update_needed: bool,
}

/// Decides whether a runner may connect. The runner's half is `Credentials` in `crates/runner`.
pub trait RunnerAuth: Send + Sync + 'static {
    fn authenticate<'a>(
        &'a self,
        hello: &'a Hello,
        address: ClientIp,
        channel: &'a mut AuthChannel<'_>,
    ) -> BoxFuture<'a, Result<Authenticated, AuthError>>;

    /// Remembers that the runner is here, and says whether it may stay. The answer is `false`
    /// after it was revoked.
    fn seen<'a>(
        &'a self,
        identity: RunnerIdentity,
        sighting: Sighting<'a>,
    ) -> BoxFuture<'a, Result<bool, AuthError>>;

    /// Revokes the runner so it is disconnected and cannot log in again.
    fn revoke(&self, _identity: RunnerIdentity) -> BoxFuture<'_, Result<bool, AuthError>> {
        Box::pin(async { Ok(true) })
    }
}
