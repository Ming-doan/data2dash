//! Encrypted secret storage for data-source passwords and AI provider keys.

mod db;
mod key;
#[cfg(test)]
mod tests;

use std::{
    fmt, io,
    path::{Path, PathBuf},
    sync::Mutex,
};

use rusqlite::Connection;
use zeroize::Zeroizing;

use self::key::MasterKey;

/// Decrypted secret bytes kept in zeroized memory and redacted from logs.
pub struct SecretBytes(Zeroizing<Vec<u8>>);

impl SecretBytes {
    #[must_use]
    pub fn new(bytes: Vec<u8>) -> Self {
        Self(Zeroizing::new(bytes))
    }

    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.0.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl From<Vec<u8>> for SecretBytes {
    fn from(bytes: Vec<u8>) -> Self {
        Self::new(bytes)
    }
}

impl fmt::Debug for SecretBytes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

impl fmt::Display for SecretBytes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

/// Errors returned by [`SecretStore`]. Messages never quote key material or secret values.
#[derive(Debug, thiserror::Error)]
pub enum SecretError {
    #[error("cannot use {}: {source}", path.display())]
    Io { path: PathBuf, source: io::Error },
    #[error(
        "secret key {} is missing while the secret database already exists; restore the key file \
         before starting the runner",
        path.display()
    )]
    KeyMissing { path: PathBuf },
    #[error("secret key {} is damaged and was left untouched", path.display())]
    KeyDamaged { path: PathBuf },
    #[error("secret encryption or authentication failed")]
    Crypto,
    #[error("secret database operation failed")]
    Database,
}

/// SQLite-backed secret store encrypted with XChaCha20-Poly1305.
pub struct SecretStore {
    key: MasterKey,
    conn: Mutex<Connection>,
}

impl SecretStore {
    /// Opens or initializes the secret store inside `secrets_dir` (`0700`).
    pub fn open(secrets_dir: &Path) -> Result<Self, SecretError> {
        let key = MasterKey::open_or_create(secrets_dir)?;
        let conn = db::open_db(secrets_dir)?;
        Ok(Self {
            key,
            conn: Mutex::new(conn),
        })
    }

    /// Inserts or replaces an encrypted secret under `(scope, id)` with a fresh random nonce.
    pub fn put(&self, scope: &str, id: &str, plaintext: &[u8]) -> Result<(), SecretError> {
        let (nonce, ciphertext) = db::encrypt(&self.key, scope, id, plaintext)?;
        let conn = self.conn.lock().map_err(|_| SecretError::Database)?;
        db::upsert(&conn, scope, id, &nonce, &ciphertext)
    }

    /// Reads and decrypts the secret under `(scope, id)`, returning `None` if absent.
    pub fn get(&self, scope: &str, id: &str) -> Result<Option<SecretBytes>, SecretError> {
        let row = {
            let conn = self.conn.lock().map_err(|_| SecretError::Database)?;
            db::fetch(&conn, scope, id)?
        };
        let Some(row) = row else {
            return Ok(None);
        };
        db::decrypt(&self.key, scope, id, &row.nonce, &row.ciphertext).map(Some)
    }

    /// Deletes the secret under `(scope, id)`. Returns `true` if a row was removed.
    pub fn delete(&self, scope: &str, id: &str) -> Result<bool, SecretError> {
        let conn = self.conn.lock().map_err(|_| SecretError::Database)?;
        db::delete(&conn, scope, id)
    }

    /// Lists sorted secret IDs stored under `scope`.
    pub fn list_ids(&self, scope: &str) -> Result<Vec<String>, SecretError> {
        let conn = self.conn.lock().map_err(|_| SecretError::Database)?;
        db::list_ids(&conn, scope)
    }
}
