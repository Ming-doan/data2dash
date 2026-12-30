//! Local Parquet cache and sync state for Google Sheets sources under `<project.data>/gsheets/`.

use std::{
    fs::{self, DirBuilder},
    io,
    os::unix::fs::DirBuilderExt,
    path::PathBuf,
};

use data2dash_protocol::worker::{ImportedTable, TableFile};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{files::store::replace, layout::DataLayout, projects::ProjectDir};

const FOLDER: &str = "gsheets";
const STATE_FILE: &str = "state.json";

#[derive(Clone, Serialize, Deserialize)]
pub struct SheetState {
    pub spreadsheet_id: String,
    #[serde(default)]
    pub modified_time: Option<String>,
    #[serde(default)]
    pub drive_version: Option<String>,
    pub synced_at: u64,
    #[serde(default)]
    pub tables: Vec<ImportedTable>,
    #[serde(default)]
    pub version: u32,
}

pub fn root(project: &ProjectDir) -> PathBuf {
    project.data.join(FOLDER)
}

pub fn dir(project: &ProjectDir, source_id: Uuid) -> PathBuf {
    root(project).join(source_id.to_string())
}

pub fn tables_dir(project: &ProjectDir, source_id: Uuid, version: u32) -> PathBuf {
    dir(project, source_id).join(format!("tables-{version}"))
}

pub fn table_files(project: &ProjectDir, source_id: Uuid, state: &SheetState) -> Vec<TableFile> {
    let folder = tables_dir(project, source_id, state.version);
    state
        .tables
        .iter()
        .map(|table| TableFile {
            name: table.name.clone(),
            path: folder.join(&table.file),
        })
        .collect()
}

pub fn all_files_present(project: &ProjectDir, source_id: Uuid, state: &SheetState) -> bool {
    !state.tables.is_empty()
        && table_files(project, source_id, state)
            .into_iter()
            .all(|file| file.path.is_file())
}

pub fn load(project: &ProjectDir, source_id: Uuid) -> io::Result<Option<SheetState>> {
    match fs::read(dir(project, source_id).join(STATE_FILE)) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(io::Error::from),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

pub fn save(project: &ProjectDir, source_id: Uuid, state: &SheetState) -> io::Result<()> {
    let source_dir = dir(project, source_id);
    DirBuilder::new()
        .recursive(true)
        .mode(0o750)
        .create(&source_dir)?;
    let bytes = serde_json::to_vec(state)?;
    replace(&source_dir.join(STATE_FILE), &bytes)
}

pub fn remove(project: &ProjectDir, source_id: Uuid) -> io::Result<()> {
    match fs::remove_dir_all(dir(project, source_id)) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

pub fn remove_source_everywhere(layout: &DataLayout, source_id: Uuid) {
    let Ok(entries) = fs::read_dir(layout.projects_dir()) else {
        return;
    };
    for entry in entries.flatten() {
        let gsheet_dir = entry
            .path()
            .join("data")
            .join(FOLDER)
            .join(source_id.to_string());
        if gsheet_dir.exists() {
            let _ = fs::remove_dir_all(gsheet_dir);
        }
    }
}
