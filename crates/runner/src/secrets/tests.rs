use std::{
    fs::{self, Permissions},
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    sync::Barrier,
};

use rusqlite::{Connection, params};
use uuid::Uuid;

use super::{
    SecretBytes, SecretError, SecretStore,
    key::{DB_FILE, KEY_FILE},
};

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        Self(std::env::temp_dir().join(format!("d2d-secrets-test-{}", Uuid::now_v7())))
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn mode(path: &std::path::Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[test]
fn round_trip_put_get_delete_list_across_reopen() {
    let dir = TempDir::new();
    let store = SecretStore::open(&dir.0).unwrap();

    store
        .put("datasource", "pg-main", b"s3cr3t-password")
        .unwrap();
    store.put("datasource", "duckdb-s3", b"key-123").unwrap();
    store.put("provider", "anthropic", b"sk-ant-999").unwrap();

    assert_eq!(
        store.list_ids("datasource").unwrap(),
        vec!["duckdb-s3", "pg-main"]
    );
    assert_eq!(
        store
            .get("datasource", "pg-main")
            .unwrap()
            .unwrap()
            .as_bytes(),
        b"s3cr3t-password"
    );
    assert!(store.get("datasource", "missing").unwrap().is_none());

    drop(store);
    let reopened = SecretStore::open(&dir.0).unwrap();
    assert_eq!(
        reopened
            .get("datasource", "pg-main")
            .unwrap()
            .unwrap()
            .as_bytes(),
        b"s3cr3t-password"
    );
    assert_eq!(
        reopened
            .get("provider", "anthropic")
            .unwrap()
            .unwrap()
            .as_bytes(),
        b"sk-ant-999"
    );

    assert!(reopened.delete("datasource", "duckdb-s3").unwrap());
    assert!(!reopened.delete("datasource", "duckdb-s3").unwrap());
    assert_eq!(reopened.list_ids("datasource").unwrap(), vec!["pg-main"]);
}

#[test]
fn overwrite_rotates_24_byte_nonce() {
    let dir = TempDir::new();
    let store = SecretStore::open(&dir.0).unwrap();
    store.put("datasource", "db1", b"pw-v1").unwrap();

    let db_path = dir.0.join(DB_FILE);
    let read_nonce = || -> Vec<u8> {
        let conn = Connection::open(&db_path).unwrap();
        conn.query_row(
            "SELECT nonce FROM secrets WHERE scope = 'datasource' AND id = 'db1'",
            [],
            |row| row.get(0),
        )
        .unwrap()
    };

    let nonce_1 = read_nonce();
    assert_eq!(nonce_1.len(), 24);

    store.put("datasource", "db1", b"pw-v2").unwrap();
    let nonce_2 = read_nonce();
    assert_eq!(nonce_2.len(), 24);
    assert_ne!(nonce_1, nonce_2);
    assert_eq!(
        store.get("datasource", "db1").unwrap().unwrap().as_bytes(),
        b"pw-v2"
    );
}

#[test]
fn tamper_and_row_swap_fail_authentication() {
    let dir = TempDir::new();
    let store = SecretStore::open(&dir.0).unwrap();
    store.put("datasource", "row-a", b"alpha-secret").unwrap();
    store.put("datasource", "row-b", b"beta-secret").unwrap();

    // Verify ciphertext in SQLite is not plaintext.
    let conn = Connection::open(dir.0.join(DB_FILE)).unwrap();
    let (nonce_a, mut ct_a): (Vec<u8>, Vec<u8>) = conn
        .query_row(
            "SELECT nonce, ciphertext FROM secrets WHERE scope = 'datasource' AND id = 'row-a'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert!(
        !ct_a
            .windows(b"alpha-secret".len())
            .any(|w| w == b"alpha-secret")
    );

    // Swap row-a ciphertext/nonce into row-b (AAD mismatch).
    conn.execute(
        "UPDATE secrets SET nonce = ?1, ciphertext = ?2 WHERE scope = 'datasource' AND id = 'row-b'",
        params![nonce_a, ct_a],
    )
    .unwrap();
    assert!(matches!(
        store.get("datasource", "row-b"),
        Err(SecretError::Crypto)
    ));

    // Flip a bit in row-a ciphertext.
    ct_a[0] ^= 0x01;
    conn.execute(
        "UPDATE secrets SET ciphertext = ?1 WHERE scope = 'datasource' AND id = 'row-a'",
        params![ct_a],
    )
    .unwrap();
    assert!(matches!(
        store.get("datasource", "row-a"),
        Err(SecretError::Crypto)
    ));
}

#[test]
fn concurrent_opens_agree_on_one_key_and_clean_stale_drafts() {
    let dir = TempDir::new();
    fs::create_dir_all(&dir.0).unwrap();
    let stale_draft = dir.0.join(format!(".{KEY_FILE}.{}", Uuid::now_v7()));
    fs::write(&stale_draft, b"half-written-key").unwrap();

    let barrier = Barrier::new(8);
    let keys: Vec<Vec<u8>> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..8)
            .map(|_| {
                scope.spawn(|| {
                    barrier.wait();
                    let _store = SecretStore::open(&dir.0).unwrap();
                    fs::read(dir.0.join(KEY_FILE)).unwrap()
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });

    assert!(keys.iter().all(|k| k == &keys[0]));
    assert_eq!(keys[0].len(), 32);
    assert!(!stale_draft.exists());
}

#[test]
fn missing_key_with_existing_db_errors_without_overwriting() {
    let dir = TempDir::new();
    let store = SecretStore::open(&dir.0).unwrap();
    store.put("datasource", "db1", b"pw").unwrap();
    drop(store);

    let key_path = dir.0.join(KEY_FILE);
    fs::remove_file(&key_path).unwrap();

    let err = SecretStore::open(&dir.0).err().unwrap();
    assert!(matches!(err, SecretError::KeyMissing { .. }));
    assert!(!key_path.exists());
}

#[test]
fn damaged_key_file_returns_error_without_replacing() {
    let dir = TempDir::new();
    let _store = SecretStore::open(&dir.0).unwrap();
    let key_path = dir.0.join(KEY_FILE);
    fs::write(&key_path, b"too-short").unwrap();

    let err = SecretStore::open(&dir.0).err().unwrap();
    assert!(matches!(err, SecretError::KeyDamaged { .. }));
    assert_eq!(fs::read(&key_path).unwrap(), b"too-short");
}

#[test]
fn loose_key_and_db_permissions_are_tightened_to_0600() {
    let dir = TempDir::new();
    let _store = SecretStore::open(&dir.0).unwrap();

    let key_path = dir.0.join(KEY_FILE);
    let db_path = dir.0.join(DB_FILE);
    assert_eq!(mode(&dir.0), 0o700);
    assert_eq!(mode(&key_path), 0o600);
    assert_eq!(mode(&db_path), 0o600);

    fs::set_permissions(&dir.0, Permissions::from_mode(0o755)).unwrap();
    fs::set_permissions(&key_path, Permissions::from_mode(0o644)).unwrap();
    fs::set_permissions(&db_path, Permissions::from_mode(0o644)).unwrap();

    let _reopened = SecretStore::open(&dir.0).unwrap();
    assert_eq!(mode(&dir.0), 0o700);
    assert_eq!(mode(&key_path), 0o600);
    assert_eq!(mode(&db_path), 0o600);
}

#[test]
fn debug_display_and_errors_never_leak_secret_or_key_bytes() {
    let secret = SecretBytes::new(b"ultra-secret-password".to_vec());
    assert_eq!(format!("{secret:?}"), "[REDACTED]");
    assert_eq!(format!("{secret}"), "[REDACTED]");

    let dir = TempDir::new();
    let store = SecretStore::open(&dir.0).unwrap();
    store
        .put("datasource", "db", b"ultra-secret-password")
        .unwrap();
    let err = SecretError::Crypto.to_string();
    assert!(!err.contains("ultra-secret-password"));
}
