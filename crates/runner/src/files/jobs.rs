//! Previews and imports. They run after the request is answered, and `get` tells when they end.

use std::{fs, io, os::unix::fs::DirBuilderExt, sync::Arc, time::Duration};

use data2dash_protocol::{
    Failure,
    files::{
        FileError, FileErrorCode, FileFormat, FileState, FileStatus, MAX_PREVIEW_BYTES, ReadOptions,
    },
    worker::{ImportedTable, Job, Reply, Source},
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{Files, lock, store, store_failure};
use crate::{
    projects::ProjectDir,
    worker::{JobDir, WorkerError},
};

const WALL_TIME: Duration = Duration::from_secs(10 * 60);

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Preview,
    Import,
}

impl Files {
    /// Starts to read a file. `replaces` is a file whose names of tables and chosen types are kept.
    pub fn start(
        self: &Arc<Self>,
        kind: Kind,
        project_id: Uuid,
        file_id: Uuid,
        options: ReadOptions,
        replaces: Option<Uuid>,
    ) -> Result<FileState, Failure> {
        let project = self.project(project_id)?;
        let _changes = lock(&self.changes);
        let mut state = Self::load(&project, file_id)?;
        if state.format == FileFormat::Sqlite {
            return Err(Failure::new(
                FileErrorCode::UnsupportedFormat.as_str(),
                "SQLite files do not need preview or Parquet conversion",
            ));
        }
        if state.status == FileStatus::Uploading {
            return Err(Failure::new(
                "upload_incomplete",
                "the upload is not finished",
            ));
        }
        if lock(&self.running).contains_key(&file_id) {
            return Err(Failure::new("file_busy", "the file is being read already"));
        }
        let previous = match replaces {
            Some(replaces) => Self::load(&project, replaces)?.tables,
            None => Vec::new(),
        };
        let name = state
            .name
            .rsplit_once('.')
            .map_or(state.name.as_str(), |(stem, _)| stem);
        let source = Source {
            input: store::original(&project, &state),
            format: state.format,
            name: name.to_owned(),
            options,
            previous,
        };
        state.status = match kind {
            Kind::Preview => FileStatus::Previewing,
            Kind::Import => FileStatus::Importing,
        };
        state.error = None;
        match fs::remove_file(store::dir(&project, file_id).join(store::PREVIEW)) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => {
                return Err(store_failure(&error));
            }
            _ => {}
        }
        Self::save(&project, &mut state)?;

        let cancel = CancellationToken::new();
        lock(&self.running).insert(file_id, cancel.clone());
        let files = Arc::clone(self);
        let version = state.version + 1;
        tokio::spawn(async move {
            let result = files
                .read(kind, &project, file_id, version, source, &cancel)
                .await;
            files.finish(&project, file_id, result);
        });
        Ok(state.to_wire())
    }

    async fn read(
        &self,
        kind: Kind,
        project: &ProjectDir,
        file_id: Uuid,
        version: u32,
        source: Source,
        cancel: &CancellationToken,
    ) -> Result<Done, FileError> {
        let dir = JobDir::create(project).map_err(|error| failed(&error))?;
        let job = match kind {
            Kind::Preview => Job::Preview(source),
            Kind::Import => Job::Import {
                source,
                out: dir.out(),
            },
        };
        let reply = self.worker.run(project, &dir, job, WALL_TIME, cancel).await;
        match (kind, reply) {
            (Kind::Preview, Ok(Reply::Preview(preview))) => {
                let json = serde_json::to_vec(&preview)
                    .map_err(|error| failed(&io::Error::from(error)))?;
                if json.len() > MAX_PREVIEW_BYTES {
                    return Err(FileErrorCode::TooManyColumns.into());
                }
                store::replace(&store::dir(project, file_id).join(store::PREVIEW), &json)
                    .map_err(|error| failed(&error))?;
                Ok(Done::Previewed)
            }
            (Kind::Import, Ok(Reply::Imported(tables))) => {
                keep(project, file_id, version, &dir, &tables).map_err(|error| failed(&error))?;
                Ok(Done::Imported(tables, version))
            }
            (_, Ok(Reply::File(error))) => Err(error),
            (_, Ok(_)) => Err(FileErrorCode::WorkerFailed.into()),
            (_, Err(error)) => Err(worker_error(&error)),
        }
    }

    fn finish(&self, project: &ProjectDir, file_id: Uuid, result: Result<Done, FileError>) {
        let _changes = lock(&self.changes);
        lock(&self.running).remove(&file_id);
        // The file can be gone by now.
        let Ok(mut state) = Self::load(project, file_id) else {
            return;
        };
        match result {
            Ok(Done::Previewed) => state.status = FileStatus::Previewed,
            Ok(Done::Imported(tables, version)) => {
                state.status = FileStatus::Ready;
                state.tables = tables;
                state.version = version;
                // A query that started before may still read the version before this one.
                if let Some(old) = version.checked_sub(2) {
                    let _ = fs::remove_dir_all(store::tables_dir(project, file_id, old));
                }
            }
            Err(error) => {
                state.status = FileStatus::Failed;
                state.error = Some(error);
            }
        }
        if let Err(failure) = Self::save(project, &mut state) {
            tracing::error!(code = %failure.code, "cannot save the state of a file");
        }
    }
}

enum Done {
    Previewed,
    Imported(Vec<ImportedTable>, u32),
}

fn keep(
    project: &ProjectDir,
    file_id: Uuid,
    version: u32,
    dir: &JobDir,
    tables: &[ImportedTable],
) -> io::Result<()> {
    let folder = store::tables_dir(project, file_id, version);
    // Left over from an import that did not finish.
    let _ = fs::remove_dir_all(&folder);
    // Not recursive: the folder of a deleted file must not come back.
    fs::DirBuilder::new().mode(0o750).create(&folder)?;
    for table in tables {
        dir.take_output(&table.file, &folder.join(&table.file))?;
    }
    Ok(())
}

fn failed(error: &io::Error) -> FileError {
    tracing::error!(%error, "cannot store the result of a job");
    FileErrorCode::WorkerFailed.into()
}

fn worker_error(error: &WorkerError) -> FileError {
    tracing::warn!(%error, "a job of the worker did not finish");
    match error {
        WorkerError::Timeout => FileErrorCode::WorkerTimeout,
        WorkerError::OutOfMemory => FileErrorCode::WorkerOutOfMemory,
        WorkerError::Cancelled => FileErrorCode::Interrupted,
        WorkerError::Failed(_) => FileErrorCode::WorkerFailed,
    }
    .into()
}
