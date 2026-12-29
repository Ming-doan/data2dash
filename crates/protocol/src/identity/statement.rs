use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use sha2::{Digest, Sha256};

use super::{BadSignature, Base64};

/// Bytes to sign or to hash. The purpose comes first, so that a signature for one purpose is
/// worth nothing for another. Each part has its length in front, so that two different lists of
/// parts never give the same bytes.
pub struct Statement(Vec<u8>);

impl Statement {
    pub fn new(purpose: &str) -> Self {
        Self(Vec::new()).with(purpose.as_bytes())
    }

    pub fn with(mut self, part: &[u8]) -> Self {
        let length = u32::try_from(part.len()).expect("parts are short");
        self.0.extend(length.to_be_bytes());
        self.0.extend(part);
        self
    }

    pub fn sign(&self, key: &SigningKey) -> Base64<64> {
        Base64(key.sign(&self.0).to_bytes())
    }

    /// Strict, so that a weak public key cannot make one signature fit many statements.
    pub fn verify(&self, key: &Base64<32>, signature: &Base64<64>) -> Result<(), BadSignature> {
        VerifyingKey::from_bytes(&key.0)
            .and_then(|key| key.verify_strict(&self.0, &Signature::from_bytes(&signature.0)))
            .map_err(|_| BadSignature)
    }

    pub fn hash(&self) -> [u8; 32] {
        Sha256::digest(&self.0).into()
    }

    pub fn into_bytes(self) -> Vec<u8> {
        self.0
    }
}
