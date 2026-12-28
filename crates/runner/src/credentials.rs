use data2dash_protocol::handshake::{AuthChannel, HandshakeError};
use futures_util::future::BoxFuture;

/// Proves to the server who this runner is. The server's half is `RunnerAuth` in `crates/server`.
pub trait Credentials: Send + Sync + 'static {
    fn authenticate<'a>(
        &'a self,
        channel: &'a mut AuthChannel<'_>,
    ) -> BoxFuture<'a, Result<(), HandshakeError>>;
}

/// A runner without an identity. The server refuses it. Pairing (#15) replaces this.
pub struct Unpaired;

impl Credentials for Unpaired {
    fn authenticate<'a>(
        &'a self,
        _channel: &'a mut AuthChannel<'_>,
    ) -> BoxFuture<'a, Result<(), HandshakeError>> {
        Box::pin(async { Ok(()) })
    }
}
