use ed25519_dalek::SigningKey;
use serde::{Deserialize, Serialize};

use super::{BadSignature, Base64, base32, statement::Statement};

/// 100 bits. Nobody can search for other keys with the same text.
const FINGERPRINT_SYMBOLS: usize = 20;

/// The public half of a runner's identity. It never changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublicKeys {
    /// Ed25519, proves who the runner is.
    pub signing_key: Base64<32>,
    /// X25519, for secrets that only the runner may read.
    pub sealing_key: Base64<32>,
    /// `signing_key` signs `sealing_key`, so that nobody can swap that one alone.
    pub sealing_key_signature: Base64<64>,
}

impl PublicKeys {
    pub fn sign(signing_key: &SigningKey, sealing_key: [u8; 32]) -> Self {
        let sealing_key = Base64(sealing_key);
        Self {
            signing_key: Base64(signing_key.verifying_key().to_bytes()),
            sealing_key,
            sealing_key_signature: sealing_statement(&sealing_key).sign(signing_key),
        }
    }

    pub fn verify(&self) -> Result<(), BadSignature> {
        sealing_statement(&self.sealing_key).verify(&self.signing_key, &self.sealing_key_signature)
    }

    /// A short text for people to compare, such as `7Q2M-0XKD-93TB-HV5R-E8WA`.
    pub fn fingerprint(&self) -> String {
        let hash = Statement::new("data2dash runner fingerprint v1")
            .with(&self.signing_key.0)
            .with(&self.sealing_key.0)
            .hash();
        let symbols: Vec<u8> = (0..FINGERPRINT_SYMBOLS)
            .map(|symbol| {
                let value = (0..5).fold(0, |value, bit| {
                    let position = symbol * 5 + bit;
                    let bit = hash[position / 8] >> (7 - position % 8) & 1;
                    value << 1 | bit
                });
                base32::ALPHABET[usize::from(value)]
            })
            .collect();
        base32::grouped(&symbols)
    }
}

fn sealing_statement(sealing_key: &Base64<32>) -> Statement {
    Statement::new("data2dash runner sealing key v1").with(&sealing_key.0)
}
