//! The two key pairs of this runner and the ID that it got from the platform. The private keys
//! never leave the data folder.

mod files;
mod sealing;

use std::{fmt, path::Path};

use data2dash_protocol::{
    identity::{Base64, PublicKeys},
    sources::SealedSecret,
};
use ed25519_dalek::SigningKey;
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use x25519_dalek::{PublicKey, StaticSecret};
use zeroize::Zeroizing;

use self::files::Folder;
pub use self::{
    files::FileError,
    sealing::{HPKE_INFO, SealedOpenError},
};
use crate::secrets::SecretBytes;

/// Both private keys. It is written once and never changed.
const KEYS: &str = "identity.json";
/// The ID from the pairing. Without this file the runner is not paired.
const PAIRED: &str = "runner.json";

pub struct Identity {
    signing: SigningKey,
    sealing: StaticSecret,
    public: PublicKeys,
}

#[derive(Serialize, Deserialize)]
struct KeysFile {
    signing_key: Zeroizing<String>,
    sealing_key: Zeroizing<String>,
    /// Of the public keys. It shows that the private ones are damaged.
    fingerprint: String,
}

#[derive(Serialize, Deserialize)]
struct PairedFile {
    runner_id: Uuid,
    /// Of the keys that were paired.
    fingerprint: String,
}

impl Identity {
    fn generate() -> Self {
        Self::new(random(), random())
    }

    fn new(signing: Zeroizing<[u8; 32]>, sealing: Zeroizing<[u8; 32]>) -> Self {
        let signing = SigningKey::from_bytes(&signing);
        let sealing = StaticSecret::from(*sealing);
        let public = PublicKeys::sign(&signing, PublicKey::from(&sealing).to_bytes());
        Self {
            signing,
            sealing,
            public,
        }
    }

    pub fn signing_key(&self) -> &SigningKey {
        &self.signing
    }

    pub fn public(&self) -> &PublicKeys {
        &self.public
    }

    /// Decrypts a browser-sealed HPKE envelope bound to `aad` using this runner's X25519 private key.
    pub fn open_sealed(
        &self,
        envelope: &SealedSecret,
        aad: &[u8],
    ) -> Result<SecretBytes, SealedOpenError> {
        sealing::open_sealed(&self.sealing, envelope, aad)
    }

    fn to_file(&self) -> KeysFile {
        let encode = |key: &[u8; 32]| Zeroizing::new(Base64(*key).encode());
        KeysFile {
            signing_key: encode(self.signing.as_bytes()),
            sealing_key: encode(self.sealing.as_bytes()),
            fingerprint: self.public.fingerprint(),
        }
    }

    fn from_file(file: &KeysFile) -> Option<Self> {
        let decode = |key: &str| Base64::decode(key).map(|key| Zeroizing::new(key.0));
        let identity = Self::new(decode(&file.signing_key)?, decode(&file.sealing_key)?);
        (identity.public.fingerprint() == file.fingerprint).then_some(identity)
    }
}

/// Without the private keys, so that they cannot reach a log by accident.
impl fmt::Debug for Identity {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let fingerprint = self.public.fingerprint();
        formatter
            .debug_tuple("Identity")
            .field(&fingerprint)
            .finish()
    }
}

fn random() -> Zeroizing<[u8; 32]> {
    let mut bytes = Zeroizing::new([0; 32]);
    getrandom::fill(bytes.as_mut_slice()).expect("the operating system gives random bytes");
    bytes
}

/// The files of the identity in the data folder.
pub struct IdentityFiles {
    folder: Folder,
}

impl IdentityFiles {
    /// Creates the folder when it is missing.
    pub fn open(folder: &Path) -> Result<Self, FileError> {
        let folder = Folder::open(folder)?;
        Ok(Self { folder })
    }

    /// The identity of this runner. The first start makes it.
    pub fn identity(&self) -> Result<Identity, FileError> {
        let identity = self.read_or_create_identity()?;
        self.folder.remove_drafts(KEYS);
        Ok(identity)
    }

    fn read_or_create_identity(&self) -> Result<Identity, FileError> {
        if let Some(identity) = self.read_identity()? {
            return Ok(identity);
        }
        // New keys would not fit the ID, and the server would refuse them without a reason.
        if self.folder.read::<PairedFile>(PAIRED)?.is_some() {
            return Err(self
                .folder
                .damaged(KEYS, "it is missing, but this runner is paired"));
        }
        let identity = Identity::generate();
        if self.folder.create(KEYS, &identity.to_file())? {
            return Ok(identity);
        }
        // Another process was faster. Its keys count.
        self.read_identity()?
            .ok_or_else(|| self.folder.damaged(KEYS, "it disappeared"))
    }

    fn read_identity(&self) -> Result<Option<Identity>, FileError> {
        let Some(file) = self.folder.read::<KeysFile>(KEYS)? else {
            return Ok(None);
        };
        let identity = Identity::from_file(&file);
        let damaged = || {
            self.folder
                .damaged(KEYS, "the keys do not fit the fingerprint")
        };
        identity.ok_or_else(damaged).map(Some)
    }

    /// The ID from the pairing, or nothing before it.
    pub fn runner_id(&self, identity: &Identity) -> Result<Option<Uuid>, FileError> {
        let Some(file) = self.folder.read::<PairedFile>(PAIRED)? else {
            return Ok(None);
        };
        if file.fingerprint != identity.public.fingerprint() {
            return Err(self.folder.damaged(PAIRED, "it belongs to other keys"));
        }
        self.folder.remove_drafts(PAIRED);
        Ok(Some(file.runner_id))
    }

    /// Returns after the ID is safe on the disk.
    pub fn save_runner_id(&self, identity: &Identity, runner_id: Uuid) -> Result<(), FileError> {
        let file = PairedFile {
            runner_id,
            fingerprint: identity.public.fingerprint(),
        };
        if self.folder.create(PAIRED, &file)? || self.runner_id(identity)? == Some(runner_id) {
            return Ok(());
        }
        Err(self.folder.damaged(PAIRED, "it names another runner"))
    }
}

#[cfg(test)]
mod tests;
