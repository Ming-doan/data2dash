//! Files that are written once: complete or not at all, and never over another one.

use std::{
    fs::{self, DirBuilder, DirEntry, File, OpenOptions, Permissions},
    io::{self, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};

use serde::{Serialize, de::DeserializeOwned};
use uuid::Uuid;
use zeroize::Zeroizing;

const OWNER_ONLY: u32 = 0o600;

/// The errors name the file and never quote it.
#[derive(Debug, thiserror::Error)]
pub enum FileError {
    #[error("cannot use {}: {source}", path.display())]
    Io { path: PathBuf, source: io::Error },
    #[error(
        "{} is damaged: {reason}. Nothing was changed. Bring the file back from a copy, or revoke \
         this runner in the app and pair again with an empty data folder",
        path.display()
    )]
    Damaged { path: PathBuf, reason: &'static str },
}

pub struct Folder(PathBuf);

impl Folder {
    pub fn open(path: &Path) -> Result<Self, FileError> {
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(path)
            .map_err(|source| io_error(path, source))?;
        Ok(Self(path.to_owned()))
    }

    pub fn damaged(&self, name: &str, reason: &'static str) -> FileError {
        let path = self.0.join(name);
        FileError::Damaged { path, reason }
    }

    pub fn read<T: DeserializeOwned>(&self, name: &str) -> Result<Option<T>, FileError> {
        let path = self.0.join(name);
        let content = match fs::read(&path) {
            Ok(content) => Zeroizing::new(content),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(source) => return Err(io_error(&path, source)),
        };
        keep_private(&path)?;
        // The reason of the parser could quote a key.
        serde_json::from_slice(&content)
            .map(Some)
            .map_err(|_| self.damaged(name, "it is incomplete or not in the right form"))
    }

    /// Whether the file is new. One that is there already stays as it is.
    pub fn create(&self, name: &str, record: &impl Serialize) -> Result<bool, FileError> {
        let content = serde_json::to_vec_pretty(record).expect("records can be written as JSON");
        let content = Zeroizing::new(content);
        let path = self.0.join(name);
        let draft = self
            .0
            .join(format!("{}{}", draft_prefix(name), Uuid::now_v7()));
        let created = write(&draft, &content).and_then(|()| publish(&draft, &path));
        // A draft that could not be written fully must not stay either.
        let _ = fs::remove_file(&draft);
        let created = created.map_err(|source| io_error(&path, source))?;
        File::open(&self.0)
            .and_then(|folder| folder.sync_all())
            .map_err(|source| io_error(&self.0, source))?;
        Ok(created)
    }

    /// Removes what a killed process left behind. Only call it when the file itself exists: then
    /// no draft can get its name any more, not even one that somebody writes right now.
    pub fn remove_drafts(&self, name: &str) {
        let prefix = draft_prefix(name);
        let is_draft = |entry: &DirEntry| {
            let name = entry.file_name();
            let id = name.to_str().and_then(|name| name.strip_prefix(&prefix));
            id.is_some_and(|id| Uuid::try_parse(id).is_ok())
        };
        let remove = || -> io::Result<()> {
            for entry in fs::read_dir(&self.0)? {
                let entry = entry?;
                if is_draft(&entry) {
                    match fs::remove_file(entry.path()) {
                        // Another start was faster.
                        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                        result => result?,
                    }
                }
            }
            Ok(())
        };
        if let Err(error) = remove() {
            tracing::warn!(%error, "an old draft of a key file could not be removed");
        }
    }
}

fn draft_prefix(name: &str) -> String {
    format!(".{name}.")
}

fn io_error(path: &Path, source: io::Error) -> FileError {
    let path = path.to_owned();
    FileError::Io { path, source }
}

fn write(path: &Path, content: &[u8]) -> io::Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(OWNER_ONLY)
        .open(path)?;
    file.write_all(content)?;
    file.sync_all()
}

/// Gives a complete file its name. Unlike a rename, a link never replaces another file.
fn publish(draft: &Path, path: &Path) -> io::Result<bool> {
    match fs::hard_link(draft, path) {
        Ok(()) => Ok(true),
        // The second case: another start has the name already and removed this draft.
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists || path.exists() => Ok(false),
        Err(error) => Err(error),
    }
}

/// A restored copy may have lost its mode.
fn keep_private(path: &Path) -> Result<(), FileError> {
    let set = || {
        let mode = fs::metadata(path)?.permissions().mode();
        if mode & 0o077 != 0 {
            tracing::warn!(path = %path.display(), "other users could read this file");
            fs::set_permissions(path, Permissions::from_mode(OWNER_ONLY))?;
        }
        Ok(())
    };
    set().map_err(|source| io_error(path, source))
}
