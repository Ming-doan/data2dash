//! XChaCha20-Poly1305 encryption and SQLite persistence for secrets.

use std::{
    fs::OpenOptions,
    os::unix::fs::OpenOptionsExt,
    path::Path,
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use chacha20poly1305::{
    KeyInit, Tag, XChaCha20Poly1305, XNonce,
    aead::{AeadInOut, inout::InOutBuf},
};
use rusqlite::{Connection, ErrorCode, OptionalExtension, TransactionBehavior, params};
use zeroize::Zeroizing;

use super::{
    SecretBytes, SecretError,
    key::{DB_FILE, MasterKey, tighten_mode},
};

const AAD_DOMAIN: &[u8] = b"data2dash secret v1";
const NONCE_LEN: usize = 24;
const TAG_LEN: usize = 16;
const FILE_MODE: u32 = 0o600;

pub(super) fn open_db(secrets_dir: &Path) -> Result<Connection, SecretError> {
    let db_path = secrets_dir.join(DB_FILE);
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .mode(FILE_MODE)
        .open(&db_path)
        .map_err(|source| SecretError::Io {
            path: db_path.clone(),
            source,
        })?;
    tighten_mode(&db_path, FILE_MODE)?;

    for attempt in 0u64..20 {
        let mut conn = Connection::open(&db_path).map_err(|_| SecretError::Database)?;
        match configure_and_migrate(&mut conn) {
            Ok(()) => return Ok(conn),
            Err(err) if is_busy(&err) && attempt < 19 => {
                thread::sleep(Duration::from_millis(10 + attempt * 5));
            }
            Err(_) => return Err(SecretError::Database),
        }
    }
    Err(SecretError::Database)
}

fn is_busy(err: &rusqlite::Error) -> bool {
    matches!(
        err,
        rusqlite::Error::SqliteFailure(ffi, _)
            if matches!(ffi.code, ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked)
    )
}

fn configure_and_migrate(conn: &mut Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "
        PRAGMA busy_timeout = 5000;
        PRAGMA journal_mode = WAL;
        PRAGMA secure_delete = ON;
        PRAGMA foreign_keys = ON;
        ",
    )?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let version: u32 = tx.query_row("PRAGMA user_version;", [], |row| row.get(0))?;
    if version == 0 {
        tx.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS secrets (
                scope TEXT NOT NULL,
                id TEXT NOT NULL,
                nonce BLOB NOT NULL,
                ciphertext BLOB NOT NULL,
                updated_at INTEGER NOT NULL,
                PRIMARY KEY (scope, id)
            ) STRICT;
            PRAGMA user_version = 1;
            ",
        )?;
    }
    tx.commit()
}

pub(super) fn encrypt(
    key: &MasterKey,
    scope: &str,
    id: &str,
    plaintext: &[u8],
) -> Result<([u8; NONCE_LEN], Vec<u8>), SecretError> {
    let mut nonce_bytes = [0u8; NONCE_LEN];
    getrandom::fill(&mut nonce_bytes).expect("operating system provides random bytes");
    let nonce = XNonce::from(nonce_bytes);
    let cipher = XChaCha20Poly1305::new(key.as_bytes().into());
    let aad = build_aad(scope, id)?;

    let mut out = Zeroizing::new(plaintext.to_vec());
    let tag = cipher
        .encrypt_inout_detached(&nonce, &aad, InOutBuf::from(out.as_mut_slice()))
        .map_err(|_| SecretError::Crypto)?;

    let mut sealed = Vec::with_capacity(out.len() + TAG_LEN);
    sealed.extend_from_slice(&out);
    sealed.extend_from_slice(tag.as_slice());
    Ok((nonce_bytes, sealed))
}

pub(super) fn decrypt(
    key: &MasterKey,
    scope: &str,
    id: &str,
    nonce_bytes: &[u8],
    ciphertext: &[u8],
) -> Result<SecretBytes, SecretError> {
    if nonce_bytes.len() != NONCE_LEN || ciphertext.len() < TAG_LEN {
        return Err(SecretError::Crypto);
    }
    let mut nonce = XNonce::default();
    nonce.copy_from_slice(nonce_bytes);

    let (body, tag_bytes) = ciphertext.split_at(ciphertext.len() - TAG_LEN);
    let mut tag = Tag::default();
    tag.copy_from_slice(tag_bytes);

    let cipher = XChaCha20Poly1305::new(key.as_bytes().into());
    let aad = build_aad(scope, id)?;
    let mut buf = Zeroizing::new(body.to_vec());
    cipher
        .decrypt_inout_detached(&nonce, &aad, InOutBuf::from(buf.as_mut_slice()), &tag)
        .map_err(|_| SecretError::Crypto)?;

    Ok(SecretBytes(buf))
}

fn build_aad(scope: &str, id: &str) -> Result<Vec<u8>, SecretError> {
    let parts = [AAD_DOMAIN, scope.as_bytes(), id.as_bytes()];
    let mut aad = Vec::with_capacity(parts.iter().map(|p| 4 + p.len()).sum());
    for part in parts {
        let len = u32::try_from(part.len()).map_err(|_| SecretError::Crypto)?;
        aad.extend_from_slice(&len.to_be_bytes());
        aad.extend_from_slice(part);
    }
    Ok(aad)
}

pub(super) fn upsert(
    conn: &Connection,
    scope: &str,
    id: &str,
    nonce: &[u8; NONCE_LEN],
    ciphertext: &[u8],
) -> Result<(), SecretError> {
    let updated_at = i64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs(),
    )
    .unwrap_or(i64::MAX);

    conn.execute(
        "
        INSERT INTO secrets (scope, id, nonce, ciphertext, updated_at)
        VALUES (?1, ?2, ?3, ?4, ?5)
        ON CONFLICT(scope, id) DO UPDATE SET
            nonce = excluded.nonce,
            ciphertext = excluded.ciphertext,
            updated_at = excluded.updated_at
        ",
        params![scope, id, nonce.as_slice(), ciphertext, updated_at],
    )
    .map_err(|_| SecretError::Database)?;
    Ok(())
}

pub(super) struct SealedRow {
    pub(super) nonce: Vec<u8>,
    pub(super) ciphertext: Vec<u8>,
}

pub(super) fn fetch(
    conn: &Connection,
    scope: &str,
    id: &str,
) -> Result<Option<SealedRow>, SecretError> {
    conn.query_row(
        "SELECT nonce, ciphertext FROM secrets WHERE scope = ?1 AND id = ?2",
        params![scope, id],
        |row| {
            Ok(SealedRow {
                nonce: row.get(0)?,
                ciphertext: row.get(1)?,
            })
        },
    )
    .optional()
    .map_err(|_| SecretError::Database)
}

pub(super) fn delete(conn: &Connection, scope: &str, id: &str) -> Result<bool, SecretError> {
    let changed = conn
        .execute(
            "DELETE FROM secrets WHERE scope = ?1 AND id = ?2",
            params![scope, id],
        )
        .map_err(|_| SecretError::Database)?;
    Ok(changed > 0)
}

pub(super) fn list_ids(conn: &Connection, scope: &str) -> Result<Vec<String>, SecretError> {
    let mut stmt = conn
        .prepare("SELECT id FROM secrets WHERE scope = ?1 ORDER BY id ASC")
        .map_err(|_| SecretError::Database)?;
    let rows = stmt
        .query_map(params![scope], |row| row.get(0))
        .map_err(|_| SecretError::Database)?;
    rows.collect::<Result<Vec<String>, _>>()
        .map_err(|_| SecretError::Database)
}
