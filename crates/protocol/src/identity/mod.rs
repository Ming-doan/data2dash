//! Who a runner is: its public keys, and the messages that prove it owns the private ones. They
//! travel in the `auth` step of the handshake. `docs/pairing.md` describes them.

mod base32;
mod base64;
mod keys;
mod pairing_code;
mod proof;
pub(crate) mod statement;

pub use self::{
    base64::Base64,
    keys::PublicKeys,
    pairing_code::{InvalidPairingCode, PairingCode},
    proof::{Challenge, Context, Login, Paired, Pairing, Proof},
};

/// The runner did not sign this.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("the signature is not valid")]
pub struct BadSignature;
