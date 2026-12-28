use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error};
use sha2::{Digest, Sha256};

use super::base32;

const SYMBOLS: usize = 12;

/// What a person carries from the app to the runner, such as `7Q2M-0XKD-93TB`. It has 60 random
/// bits.
#[derive(Clone, PartialEq, Eq)]
pub struct PairingCode([u8; SYMBOLS]);

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("a pairing code has 12 letters and digits, such as 7Q2M-0XKD-93TB")]
pub struct InvalidPairingCode;

impl PairingCode {
    /// `random` comes from the operating system. Each byte gives one symbol, all equally likely.
    pub fn from_random(random: [u8; SYMBOLS]) -> Self {
        Self(random.map(|byte| base32::ALPHABET[usize::from(byte) % base32::ALPHABET.len()]))
    }

    /// Reads what a person typed. Spaces, hyphens and small letters do not matter.
    pub fn parse(typed: &str) -> Result<Self, InvalidPairingCode> {
        typed
            .chars()
            .filter(|character| !character.is_whitespace() && *character != '-')
            .map(base32::read)
            .collect::<Option<Vec<u8>>>()
            .and_then(|symbols| symbols.try_into().ok())
            .map(Self)
            .ok_or(InvalidPairingCode)
    }

    /// What the server stores. A plain hash is enough: nobody can try 2^60 codes in the ten
    /// minutes that a code lives.
    pub fn hash(&self) -> [u8; 32] {
        Sha256::digest(self.0).into()
    }

    pub(super) fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

impl fmt::Display for PairingCode {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&base32::grouped(&self.0))
    }
}

/// Without the code, so that it cannot reach a log by accident.
impl fmt::Debug for PairingCode {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("PairingCode")
    }
}

impl Serialize for PairingCode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for PairingCode {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Self::parse(&String::deserialize(deserializer)?).map_err(D::Error::custom)
    }
}
