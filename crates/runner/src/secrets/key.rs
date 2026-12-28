//! Master key creation, validation, and atomic persistence (`0600`).

use std::{
    fmt,
    fs::{self, DirBuilder, File, OpenOptions, Permissions},
    io::{self, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::Path,
};

use uuid::Uuid;
use zeroize::Zeroizing;

use super::SecretError;

pub(super) const KEY_FILE: &str = "secrets.key";
pub(super) const DB_FILE: &str = "secrets.db";
const KEY_LEN: usize = 32;
const DIR_MODE: u32 = 0o700;
const FILE_MODE: u32 = 0o600;

pub(super) struct MasterKey(Zeroizing<[u8; KEY_LEN]>);

impl MasterKey {
    pub(super) fn as_bytes(&self) -> &[u8; KEY_LEN] {
        &self.0
    }

    pub(super) fn open_or_create(secrets_dir: &Path) -> Result<Self, SecretError> {
        ensure_private_dir(secrets_dir)?;

        let key_path = secrets_dir.join(KEY_FILE);
        if let Some(key) = read_existing_key(&key_path)? {
            remove_stale_drafts(secrets_dir);
            return Ok(key);
        }

        let db_path = secrets_dir.join(DB_FILE);
        if db_path
            .try_exists()
            .map_err(|source| io_err(&db_path, source))?
        {
            return Err(SecretError::KeyMissing { path: key_path });
        }

        let mut fresh = Zeroizing::new([0u8; KEY_LEN]);
        getrandom::fill(fresh.as_mut_slice()).expect("operating system provides random bytes");

        let draft_path = secrets_dir.join(format!("{}{}", draft_prefix(), Uuid::now_v7()));
        let created = write_draft(&draft_path, fresh.as_slice())
            .and_then(|()| link_key(&draft_path, &key_path));
        let _ = fs::remove_file(&draft_path);

        let created = created.map_err(|source| io_err(&key_path, source))?;
        if created {
            File::open(secrets_dir)
                .and_then(|dir| dir.sync_all())
                .map_err(|source| io_err(secrets_dir, source))?;
            remove_stale_drafts(secrets_dir);
            return Ok(Self(fresh));
        }

        let key =
            read_existing_key(&key_path)?.ok_or(SecretError::KeyMissing { path: key_path })?;
        remove_stale_drafts(secrets_dir);
        Ok(key)
    }
}

impl fmt::Debug for MasterKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

pub(super) fn ensure_private_dir(dir: &Path) -> Result<(), SecretError> {
    DirBuilder::new()
        .recursive(true)
        .mode(DIR_MODE)
        .create(dir)
        .map_err(|source| io_err(dir, source))?;
    tighten_mode(dir, DIR_MODE)
}

pub(super) fn tighten_mode(path: &Path, target_mode: u32) -> Result<(), SecretError> {
    let mode = fs::metadata(path)
        .map_err(|source| io_err(path, source))?
        .permissions()
        .mode()
        & 0o777;
    if mode & 0o077 != 0 || mode != target_mode {
        if mode & 0o077 != 0 {
            tracing::warn!(path = %path.display(), "tightening overly broad permissions on secret path");
        }
        fs::set_permissions(path, Permissions::from_mode(target_mode))
            .map_err(|source| io_err(path, source))?;
    }
    Ok(())
}

fn read_existing_key(key_path: &Path) -> Result<Option<MasterKey>, SecretError> {
    let raw = match fs::read(key_path) {
        Ok(bytes) => Zeroizing::new(bytes),
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(source) => return Err(io_err(key_path, source)),
    };
    tighten_mode(key_path, FILE_MODE)?;
    if raw.len() != KEY_LEN {
        return Err(SecretError::KeyDamaged {
            path: key_path.to_owned(),
        });
    }
    let mut key = Zeroizing::new([0u8; KEY_LEN]);
    key.copy_from_slice(&raw);
    Ok(Some(MasterKey(key)))
}

fn write_draft(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(FILE_MODE)
        .open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

fn link_key(draft: &Path, key_path: &Path) -> io::Result<bool> {
    match fs::hard_link(draft, key_path) {
        Ok(()) => Ok(true),
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists || key_path.exists() => Ok(false),
        Err(err) => Err(err),
    }
}

fn draft_prefix() -> String {
    format!(".{KEY_FILE}.")
}

fn remove_stale_drafts(dir: &Path) {
    let prefix = draft_prefix();
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(id) = name.to_str().and_then(|s| s.strip_prefix(&prefix)) else {
            continue;
        };
        if Uuid::try_parse(id).is_ok() {
            let _ = fs::remove_file(entry.path());
        }
    }
}

fn io_err(path: &Path, source: io::Error) -> SecretError {
    SecretError::Io {
        path: path.to_owned(),
        source,
    }
}
