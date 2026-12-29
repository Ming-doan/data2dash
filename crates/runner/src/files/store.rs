//! The folder of each file below `data/files/` of its project. The runner writes there, and the
//! workers of the project only read.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, DirBuilder, OpenOptions},
    io::{self, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use data2dash_protocol::{
    files::{FileError, FileFormat, FileState, FileStatus, PIECE_BYTES, Piece},
    worker::{ImportedTable, TableFile},
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::projects::ProjectDir;

const STATE: &str = "state.json";
pub const PREVIEW: &str = "preview.json";
pub const PART: &str = "upload.part";

#[derive(Clone, Serialize, Deserialize)]
pub struct State {
    pub file_id: Uuid,
    /// The name from the browser. It is shown and names a table, and is never part of a path.
    pub name: String,
    pub format: FileFormat,
    pub size: u64,
    /// SHA-256 of the pieces that are stored, by their index.
    pub pieces: BTreeMap<u32, String>,
    pub status: FileStatus,
    #[serde(default)]
    pub error: Option<FileError>,
    /// The tables of the last import that worked.
    #[serde(default)]
    pub tables: Vec<ImportedTable>,
    /// Which folder holds the files of `tables`.
    #[serde(default)]
    pub version: u32,
    /// The sources that use the file.
    #[serde(default)]
    pub sources: BTreeSet<Uuid>,
    pub updated_at: u64,
}

impl State {
    #[must_use]
    pub fn to_wire(&self) -> FileState {
        FileState {
            file_id: self.file_id,
            name: self.name.clone(),
            format: self.format,
            size: self.size,
            piece_bytes: PIECE_BYTES,
            pieces: self
                .pieces
                .iter()
                .map(|(index, sha256)| Piece {
                    index: *index,
                    sha256: sha256.clone(),
                })
                .collect(),
            status: self.status,
            error: self.error.clone(),
        }
    }
}

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

pub fn root(project: &ProjectDir) -> PathBuf {
    project.data.join("files")
}

pub fn dir(project: &ProjectDir, file_id: Uuid) -> PathBuf {
    root(project).join(file_id.to_string())
}

pub fn original(project: &ProjectDir, state: &State) -> PathBuf {
    dir(project, state.file_id).join(state.format.original_name())
}

pub fn tables_dir(project: &ProjectDir, file_id: Uuid, version: u32) -> PathBuf {
    dir(project, file_id).join(format!("tables-{version}"))
}

pub fn table_files(project: &ProjectDir, state: &State) -> Vec<TableFile> {
    let folder = tables_dir(project, state.file_id, state.version);
    state
        .tables
        .iter()
        .map(|table| TableFile {
            name: table.name.clone(),
            path: folder.join(&table.file),
        })
        .collect()
}

pub fn create(project: &ProjectDir, state: &State) -> io::Result<()> {
    DirBuilder::new()
        .recursive(true)
        .mode(0o750)
        .create(dir(project, state.file_id))?;
    save(project, state)
}

pub fn load(project: &ProjectDir, file_id: Uuid) -> io::Result<Option<State>> {
    match fs::read(dir(project, file_id).join(STATE)) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(io::Error::from),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

pub fn save(project: &ProjectDir, state: &State) -> io::Result<()> {
    let bytes = serde_json::to_vec(state)?;
    replace(&dir(project, state.file_id).join(STATE), &bytes)
}

/// Writes a file that the sandbox user of the project may read, all of it or nothing.
pub fn replace(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let new = path.with_extension("new");
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o640)
        .open(&new)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    fs::rename(new, path)
}

/// All files of a project.
pub fn list(project: &ProjectDir) -> io::Result<Vec<State>> {
    let entries = match fs::read_dir(root(project)) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut states = Vec::new();
    for entry in entries {
        let name = entry?.file_name();
        let Some(file_id) = name.to_str().and_then(|name| Uuid::parse_str(name).ok()) else {
            continue;
        };
        match load(project, file_id) {
            Ok(Some(state)) => states.push(state),
            Ok(None) => {}
            Err(error) => tracing::warn!(%file_id, %error, "cannot read the state of a file"),
        }
    }
    Ok(states)
}

pub fn remove(project: &ProjectDir, file_id: Uuid) -> io::Result<()> {
    match fs::remove_dir_all(dir(project, file_id)) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}
