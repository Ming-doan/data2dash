use ed25519_dalek::SigningKey;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{BadSignature, Base64, PairingCode, PublicKeys, statement::Statement};
use crate::version::Versions;

/// The first `auth` message, from the server.
#[derive(Debug, Serialize, Deserialize)]
pub struct Challenge {
    /// The public address of the server. The runner compares it with its own setting, only to
    /// explain a mistake. It signs its setting, never this.
    pub platform: String,
    /// Random, for this connection only.
    pub nonce: Base64<32>,
}

/// What both sides know about the connection. Every proof signs it, so that a proof is worth
/// nothing for another platform or another connection.
#[derive(Clone, Copy, Debug)]
pub struct Context<'a> {
    /// The origin of the platform, as `https://data.example.com`. Each side uses its own setting.
    pub platform: &'a str,
    /// The versions in the `hello` of the runner.
    pub versions: Versions,
    pub nonce: &'a Base64<32>,
}

impl Context<'_> {
    fn statement(&self, purpose: &str) -> Statement {
        Statement::new(purpose)
            .with(self.platform.as_bytes())
            .with(&self.versions.min.to_be_bytes())
            .with(&self.versions.max.to_be_bytes())
            .with(&self.nonce.0)
    }
}

/// The answer of the runner.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Proof {
    Login(Login),
    Pair(Pairing),
}

/// A paired runner proves that it has the key from its pairing.
#[derive(Debug, Serialize, Deserialize)]
pub struct Login {
    pub runner_id: Uuid,
    /// New at each start of the runner program. Two at the same time are two copies.
    pub instance_id: Uuid,
    signature: Base64<64>,
}

impl Login {
    pub fn sign(
        key: &SigningKey,
        context: Context<'_>,
        runner_id: Uuid,
        instance_id: Uuid,
    ) -> Self {
        Self {
            runner_id,
            instance_id,
            signature: Self::statement(context, runner_id, instance_id).sign(key),
        }
    }

    pub fn verify(&self, key: &Base64<32>, context: Context<'_>) -> Result<(), BadSignature> {
        Self::statement(context, self.runner_id, self.instance_id).verify(key, &self.signature)
    }

    fn statement(context: Context<'_>, runner_id: Uuid, instance_id: Uuid) -> Statement {
        context
            .statement("data2dash runner login v1")
            .with(runner_id.as_bytes())
            .with(instance_id.as_bytes())
    }
}

/// A new runner registers its keys with the code from the app. The server answers with `Paired`.
#[derive(Debug, Serialize, Deserialize)]
pub struct Pairing {
    pub code: PairingCode,
    pub keys: PublicKeys,
    pub instance_id: Uuid,
    signature: Base64<64>,
}

impl Pairing {
    pub fn sign(
        key: &SigningKey,
        context: Context<'_>,
        code: PairingCode,
        keys: PublicKeys,
        instance_id: Uuid,
    ) -> Self {
        Self {
            signature: Self::statement(context, &code, &keys, instance_id).sign(key),
            code,
            keys,
            instance_id,
        }
    }

    /// Checks that the sender has the private signing key, and that this key signed the other.
    pub fn verify(&self, context: Context<'_>) -> Result<(), BadSignature> {
        self.keys.verify()?;
        Self::statement(context, &self.code, &self.keys, self.instance_id)
            .verify(&self.keys.signing_key, &self.signature)
    }

    fn statement(
        context: Context<'_>,
        code: &PairingCode,
        keys: &PublicKeys,
        instance_id: Uuid,
    ) -> Statement {
        context
            .statement("data2dash runner pairing v1")
            .with(code.as_bytes())
            .with(&keys.signing_key.0)
            .with(&keys.sealing_key.0)
            .with(&keys.sealing_key_signature.0)
            .with(instance_id.as_bytes())
    }
}

/// The server has registered the keys. The runner keeps the ID for its logins.
#[derive(Debug, Serialize, Deserialize)]
pub struct Paired {
    pub runner_id: Uuid,
}
