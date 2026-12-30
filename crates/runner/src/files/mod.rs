//! Uploaded files: the pieces of an upload, what the worker makes of the file, and which sources
//! use it.

mod jobs;
pub mod store;
#[cfg(test)]
mod tests;

pub use jobs::Kind;

use std::{
    collections::HashMap,
    fs::{self, OpenOptions},
    io::{self, Seek, SeekFrom, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use data2dash_protocol::{
    Failure,
    files::{
        FileError, FileErrorCode, FileFormat, FileState, FileStatus, MAX_FILE_BYTES,
        MAX_FILE_NAME_BYTES, PIECE_BYTES, piece_count, piece_len,
    },
};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use self::store::State;
#[cfg(any(test, feature = "test-support"))]
use crate::launcher::{Launcher, UserSwitch};
use crate::{
    layout::DataLayout,
    projects::{ProjectDir, ProjectError, ProjectRegistry},
    worker::Worker,
};

/// Unfinished uploads that one project may have at the same time.
const MAX_UNFINISHED: usize = 10;
/// An upload that got no piece for this long is removed.
const UNFINISHED_SECONDS: u64 = 24 * 60 * 60;
/// A file that no source uses for this long is removed.
const UNUSED_SECONDS: u64 = 7 * 24 * 60 * 60;

const DEFAULT_IMPORT_DIR: &str = "/data/import";

pub struct Files {
    layout: DataLayout,
    projects: Arc<ProjectRegistry>,
    worker: Arc<Worker>,
    import_dir: PathBuf,
    /// Held while a state is read and written again.
    changes: Mutex<()>,
    /// The files with a preview or an import, so that deleting one stops its worker.
    running: Mutex<HashMap<Uuid, CancellationToken>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn not_found() -> Failure {
    Failure::new("file_not_found", "the file does not exist")
}

fn store_failure(error: &io::Error) -> Failure {
    tracing::error!(%error, "cannot access the file store");
    Failure::new(Failure::INTERNAL, "cannot access the file store")
}

fn project_failure(error: &ProjectError) -> Failure {
    tracing::error!(%error, "cannot prepare the project");
    Failure::new(Failure::INTERNAL, "cannot prepare the project")
}

impl Files {
    #[must_use]
    pub fn new(layout: DataLayout, projects: Arc<ProjectRegistry>, worker: Arc<Worker>) -> Self {
        let import_dir = std::env::var_os("D2D_IMPORT_DIR")
            .filter(|value| !value.is_empty())
            .map_or_else(|| PathBuf::from(DEFAULT_IMPORT_DIR), PathBuf::from);
        Self {
            layout,
            projects,
            worker,
            import_dir,
            changes: Mutex::new(()),
            running: Mutex::new(HashMap::new()),
        }
    }

    #[must_use]
    pub fn with_import_dir(mut self, import_dir: PathBuf) -> Self {
        self.import_dir = import_dir;
        self
    }

    #[must_use]
    pub fn import_dir(&self) -> &Path {
        &self.import_dir
    }

    #[must_use]
    pub fn layout(&self) -> &DataLayout {
        &self.layout
    }

    /// With workers that run as the user of the test.
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn for_tests(layout: &DataLayout, projects: &Arc<ProjectRegistry>) -> Arc<Self> {
        let launcher = Launcher::new(layout.clone(), UserSwitch::CurrentUser);
        let worker = Arc::new(Worker::new(launcher));
        Arc::new(Self::new(layout.clone(), Arc::clone(projects), worker))
    }

    #[must_use]
    pub fn worker(&self) -> &Worker {
        &self.worker
    }

    pub fn ensure_project(&self, project_id: Uuid) -> Result<ProjectDir, Failure> {
        self.projects
            .ensure(project_id)
            .map_err(|error| project_failure(&error))
    }

    fn project(&self, project_id: Uuid) -> Result<ProjectDir, Failure> {
        self.projects
            .get(project_id)
            .map_err(|error| project_failure(&error))?
            .ok_or_else(not_found)
    }

    fn load(project: &ProjectDir, file_id: Uuid) -> Result<State, Failure> {
        store::load(project, file_id)
            .map_err(|error| store_failure(&error))?
            .ok_or_else(not_found)
    }

    fn save(project: &ProjectDir, state: &mut State) -> Result<(), Failure> {
        state.updated_at = store::now();
        store::save(project, state).map_err(|error| store_failure(&error))
    }

    /// Starts an upload, or continues the unfinished one of the same file.
    pub fn create(&self, project_id: Uuid, name: &str, size: u64) -> Result<FileState, Failure> {
        if name.is_empty() || name.len() > MAX_FILE_NAME_BYTES || name.chars().any(char::is_control)
        {
            return Err(Failure::new(
                "file_name_invalid",
                "the file name is not valid",
            ));
        }
        let Some(format) = FileFormat::from_name(name) else {
            return Err(Failure::new(
                FileErrorCode::UnsupportedFormat.as_str(),
                "only .csv, .tsv, .xlsx, .parquet, .sqlite, .sqlite3 and .db files are read",
            ));
        };
        if size == 0 {
            return Err(Failure::new(
                FileErrorCode::FileEmpty.as_str(),
                "the file is empty",
            ));
        }
        if size > MAX_FILE_BYTES {
            return Err(Failure::new("file_too_large", "the file is too large"));
        }

        let project = self
            .projects
            .ensure(project_id)
            .map_err(|error| project_failure(&error))?;
        let _changes = lock(&self.changes);
        let unfinished: Vec<State> = store::list(&project)
            .map_err(|error| store_failure(&error))?
            .into_iter()
            .filter(|state| state.status == FileStatus::Uploading)
            .collect();
        if let Some(state) = unfinished
            .iter()
            .find(|state| state.name == name && state.size == size)
        {
            return Ok(state.to_wire());
        }
        if unfinished.len() >= MAX_UNFINISHED {
            return Err(Failure::new(
                "too_many_uploads",
                "the project has too many unfinished uploads",
            ));
        }
        let state = State {
            file_id: Uuid::now_v7(),
            name: name.to_owned(),
            format,
            size,
            pieces: Default::default(),
            status: FileStatus::Uploading,
            error: None,
            tables: Vec::new(),
            version: 0,
            sources: Default::default(),
            updated_at: store::now(),
        };
        store::create(&project, &state).map_err(|error| store_failure(&error))?;
        Ok(state.to_wire())
    }

    /// The state of a file, and its preview as JSON when there is one.
    pub fn get(
        &self,
        project_id: Uuid,
        file_id: Uuid,
    ) -> Result<(FileState, Option<Vec<u8>>), Failure> {
        let project = self.project(project_id)?;
        let state = Self::load(&project, file_id)?;
        let preview = match fs::read(store::dir(&project, file_id).join(store::PREVIEW)) {
            Ok(preview) => Some(preview),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(store_failure(&error)),
        };
        Ok((state.to_wire(), preview))
    }

    pub fn put_piece(
        &self,
        project_id: Uuid,
        file_id: Uuid,
        index: u32,
        sha256: &str,
        bytes: &[u8],
    ) -> Result<(), Failure> {
        let project = self.project(project_id)?;
        let digest: String = Sha256::digest(bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();

        let _changes = lock(&self.changes);
        let mut state = Self::load(&project, file_id)?;
        if piece_len(state.size, index) != u64::try_from(bytes.len()).ok() {
            return Err(Failure::new(
                "piece_invalid",
                "the piece has the wrong size or index",
            ));
        }
        if digest != sha256 {
            return Err(Failure::new(
                "piece_checksum_mismatch",
                "the checksum of the piece does not match",
            ));
        }
        if state.pieces.get(&index) == Some(&digest) {
            return Ok(());
        }
        if state.status != FileStatus::Uploading {
            return Err(Failure::new(
                "piece_invalid",
                "the upload is finished already",
            ));
        }
        // A piece that is half written must not count.
        if state.pieces.remove(&index).is_some() {
            Self::save(&project, &mut state)?;
        }
        let folder = store::dir(&project, file_id);
        let part = folder.join(store::PART);
        let write = || -> io::Result<()> {
            let mut file = OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(false)
                .mode(0o640)
                .open(&part)?;
            file.seek(SeekFrom::Start(u64::from(index) * PIECE_BYTES))?;
            file.write_all(bytes)?;
            file.sync_data()
        };
        write().map_err(|error| store_failure(&error))?;
        state.pieces.insert(index, digest);
        if state.pieces.len() as u64 == piece_count(state.size) {
            fs::rename(&part, store::original(&project, &state))
                .map_err(|error| store_failure(&error))?;
            state.status = FileStatus::Uploaded;
        }
        Self::save(&project, &mut state)
    }

    pub fn delete(&self, project_id: Uuid, file_id: Uuid) -> Result<(), Failure> {
        let project = self.project(project_id)?;
        let _changes = lock(&self.changes);
        let state = Self::load(&project, file_id)?;
        if !state.sources.is_empty() {
            return Err(Failure::new("file_in_use", "a source uses the file"));
        }
        self.remove(&project, file_id)
            .map_err(|error| store_failure(&error))
    }

    fn remove(&self, project: &ProjectDir, file_id: Uuid) -> io::Result<()> {
        if let Some(cancel) = lock(&self.running).remove(&file_id) {
            cancel.cancel();
        }
        store::remove(project, file_id)
    }

    /// Keeps the file for the source, next to the one that it uses now.
    pub fn hold(
        &self,
        project: &ProjectDir,
        file_id: Uuid,
        source_id: Uuid,
    ) -> Result<(), Failure> {
        let _changes = lock(&self.changes);
        let mut state = Self::load(project, file_id)?;
        if state.sources.insert(source_id) {
            Self::save(project, &mut state)?;
        }
        Ok(())
    }

    /// The source uses this file now. A file that it used before is removed, unless another source
    /// uses it too.
    pub fn claim(
        &self,
        project: &ProjectDir,
        file_id: Uuid,
        source_id: Uuid,
    ) -> Result<(), Failure> {
        self.hold(project, file_id, source_id)?;
        let _changes = lock(&self.changes);
        let states = store::list(project).map_err(|error| store_failure(&error))?;
        // Only older files: a slow discovery must not remove the file that replaces this one.
        for mut other in states.into_iter().filter(|other| other.file_id < file_id) {
            self.release(project, &mut other, source_id)?;
        }
        Ok(())
    }

    fn release(
        &self,
        project: &ProjectDir,
        state: &mut State,
        source_id: Uuid,
    ) -> Result<(), Failure> {
        if !state.sources.remove(&source_id) {
            return Ok(());
        }
        if state.sources.is_empty() {
            self.remove(project, state.file_id)
                .map_err(|error| store_failure(&error))
        } else {
            Self::save(project, state)
        }
    }

    /// The source was deleted.
    pub fn release_source(&self, source_id: Uuid) -> Result<(), Failure> {
        for project in self.all_projects() {
            let _changes = lock(&self.changes);
            for mut state in store::list(&project).map_err(|error| store_failure(&error))? {
                self.release(&project, &mut state, source_id)?;
            }
        }
        Ok(())
    }

    fn all_projects(&self) -> Vec<ProjectDir> {
        let Ok(entries) = fs::read_dir(self.layout.projects_dir()) else {
            return Vec::new();
        };
        entries
            .filter_map(Result::ok)
            .filter_map(|entry| Uuid::parse_str(entry.file_name().to_str()?).ok())
            .filter_map(|project_id| self.projects.get(project_id).ok().flatten())
            .collect()
    }

    /// Call it once at the start: what was running when the runner stopped is over.
    pub fn recover(&self) {
        for project in self.all_projects() {
            let _ = fs::remove_dir_all(project.work.join("jobs"));
            let _changes = lock(&self.changes);
            for mut state in store::list(&project).unwrap_or_default() {
                if matches!(state.status, FileStatus::Previewing | FileStatus::Importing) {
                    state.status = FileStatus::Failed;
                    state.error = Some(FileError::from(FileErrorCode::Interrupted));
                    let _ = Self::save(&project, &mut state);
                }
            }
        }
    }

    /// Removes left-over uploads and files that no source uses.
    pub fn clean_up(&self, now: u64) {
        for project in self.all_projects() {
            let _changes = lock(&self.changes);
            for state in store::list(&project).unwrap_or_default() {
                let keep = match state.status {
                    FileStatus::Uploading => UNFINISHED_SECONDS,
                    _ if state.sources.is_empty() => UNUSED_SECONDS,
                    _ => continue,
                };
                if now.saturating_sub(state.updated_at) > keep
                    && !lock(&self.running).contains_key(&state.file_id)
                    && let Err(error) = store::remove(&project, state.file_id)
                {
                    tracing::warn!(%error, "cannot remove a left-over file");
                }
            }
        }
    }
}
