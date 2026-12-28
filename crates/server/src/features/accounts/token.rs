//! Random secrets for sessions and email links. The database keeps only their hashes.

use std::fmt::Write;

use sha2::{Digest, Sha256};

/// 256 bits from the operating system, as hex.
pub fn generate() -> String {
    let mut bytes = [0_u8; 32];
    getrandom::fill(&mut bytes).expect("the operating system gives random bytes");
    hex(&bytes)
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut text, byte| {
        let _ = write!(text, "{byte:02x}");
        text
    })
}

/// A plain hash is enough, because nobody can guess a random 256-bit value.
pub fn hash(token: &str) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
}
