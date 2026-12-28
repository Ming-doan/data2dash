use data2dash_protocol::{
    handshake::{AuthChannel, HandshakeError},
    message::Hello,
};
use futures_util::future::BoxFuture;
use uuid::Uuid;

/// Who a runner has proved to be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RunnerIdentity {
    pub runner_id: Uuid,
    /// The one account that the runner belongs to.
    pub account_id: Uuid,
}

#[derive(Debug, thiserror::Error)]
pub enum AuthError {
    /// The log gets no reason, because whoever is refused may have sent anything.
    #[error("the runner did not prove who it is")]
    Refused,
    /// The check itself failed, for example because the database is down.
    #[error("the runner could not be checked")]
    Unavailable,
    #[error(transparent)]
    Handshake(#[from] HandshakeError),
}

/// Decides whether a runner may connect. The runner's half is `Credentials` in `crates/runner`.
pub trait RunnerAuth: Send + Sync + 'static {
    fn authenticate<'a>(
        &'a self,
        hello: &'a Hello,
        channel: &'a mut AuthChannel<'_>,
    ) -> BoxFuture<'a, Result<RunnerIdentity, AuthError>>;
}

/// Lets nobody in. The server uses it until runners can be paired (#15).
pub struct RefuseAll;

impl RunnerAuth for RefuseAll {
    fn authenticate<'a>(
        &'a self,
        _hello: &'a Hello,
        _channel: &'a mut AuthChannel<'_>,
    ) -> BoxFuture<'a, Result<RunnerIdentity, AuthError>> {
        Box::pin(async { Err(AuthError::Refused) })
    }
}
