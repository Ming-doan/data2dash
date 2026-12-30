//! Runs one job of `data2dash-worker` as the sandbox user of a project.

use std::{
    env,
    fs::{self, DirBuilder, File, OpenOptions, Permissions},
    io,
    os::unix::{
        fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
        process::ExitStatusExt,
    },
    path::{Path, PathBuf},
    process::ExitStatus,
    time::Duration,
};

use data2dash_protocol::{
    files::FileError,
    sources::ErrorPosition,
    worker::{
        ColumnInfo, Job, JobRequest, MAX_STREAM_CONTROL_LINE_BYTES, MAX_STREAM_LINE_BYTES,
        QueryErrorKind, Reply, SqliteError, StreamEnd, StreamHeader, StreamMarker,
    },
};
use futures_util::future::BoxFuture;
use serde::{
    Deserialize, Deserializer,
    de::{self, MapAccess, Visitor},
};
use tokio::{
    io::{AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader},
    sync::Semaphore,
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    connectors::{ConnectorError, Flow},
    launcher::{
        ChildHandle, Launcher,
        spec::{LaunchSpec, ResourceLimits, Role},
    },
    projects::ProjectDir,
};

const PROGRAM: &str = "data2dash-worker";
/// What DuckDB may use. It writes to disk above this.
const DUCKDB_MEMORY_BYTES: u64 = 1024 * 1024 * 1024;
/// The address space of the whole worker.
const PROCESS_MEMORY_BYTES: u64 = 4 * 1024 * 1024 * 1024;
/// The same for a worker that reads a SQLite file, where SQLite itself stops at half of it. A
/// file can ask for any amount, and six such jobs can run at once on a runner with 4 GB.
const SQLITE_PROCESS_MEMORY_BYTES: u64 = 512 * 1024 * 1024;
const MAX_REPLY_BYTES: u64 = 32 * 1024 * 1024;
const MAX_OUTPUT_BYTES: u64 = 4 * 1024 * 1024 * 1024;
const POST_STDOUT_EXIT_GRACE: Duration = Duration::from_secs(1);
/// Previews and imports at the same time.
const HEAVY_JOBS: usize = 2;
/// Pages and queries at the same time.
const LIGHT_JOBS: usize = 4;

#[derive(Debug, thiserror::Error)]
pub enum WorkerError {
    #[error("the worker took too long")]
    Timeout,
    #[error("the worker needed too much memory")]
    OutOfMemory,
    #[error("the job was cancelled")]
    Cancelled,
    #[error("the worker failed: {0}")]
    Failed(String),
}

impl From<io::Error> for WorkerError {
    fn from(error: io::Error) -> Self {
        Self::Failed(error.to_string())
    }
}

/// The folder of one job, the only place where its worker can write. It is removed when dropped.
pub struct JobDir(PathBuf);

impl JobDir {
    /// The job folder itself is closed to the sandbox user, so that it cannot put a link in the
    /// place of `out`.
    pub fn create(project: &ProjectDir) -> io::Result<Self> {
        let jobs = project.work.join("jobs");
        DirBuilder::new()
            .recursive(true)
            .mode(0o750)
            .create(&jobs)?;
        let dir = Self(jobs.join(Uuid::now_v7().to_string()));
        DirBuilder::new().mode(0o750).create(&dir.0)?;
        for name in ["out", "tmp"] {
            let path = dir.0.join(name);
            DirBuilder::new().mode(0o770).create(&path)?;
            fs::set_permissions(&path, Permissions::from_mode(0o770))?;
        }
        Ok(dir)
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.0
    }

    #[must_use]
    pub fn out(&self) -> PathBuf {
        self.0.join("out")
    }

    /// Copies a file that the worker wrote, so that the copy belongs to the runner. The worker is
    /// not trusted: a link or anything but a plain file is refused.
    pub fn take_output(&self, name: &str, to: &Path) -> io::Result<()> {
        if name.is_empty() || name.contains('/') || name.starts_with('.') {
            return Err(io::Error::from(io::ErrorKind::InvalidData));
        }
        let flags = rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK;
        let mut from: File = OpenOptions::new()
            .read(true)
            .custom_flags(i32::try_from(flags.bits()).map_err(io::Error::other)?)
            .open(self.out().join(name))?;
        let metadata = from.metadata()?;
        if !metadata.is_file() || metadata.nlink() != 1 || metadata.len() > MAX_OUTPUT_BYTES {
            return Err(io::Error::from(io::ErrorKind::InvalidData));
        }
        let mut copy = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o640)
            .open(to)?;
        io::copy(&mut from, &mut copy)?;
        copy.sync_all()
    }
}

impl Drop for JobDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub struct Worker {
    launcher: Launcher,
    heavy: Semaphore,
    light: Semaphore,
}

impl Worker {
    #[must_use]
    pub fn new(launcher: Launcher) -> Self {
        Self {
            launcher,
            heavy: Semaphore::new(HEAVY_JOBS),
            light: Semaphore::new(LIGHT_JOBS),
        }
    }

    /// Waits for a free place, runs the job and kills the worker after `wall_time`.
    pub async fn run(
        &self,
        project: &ProjectDir,
        dir: &JobDir,
        job: Job,
        wall_time: Duration,
        cancel: &CancellationToken,
    ) -> Result<Reply, WorkerError> {
        let (slots, process_memory) = match job {
            Job::Preview(_)
            | Job::Import { .. }
            | Job::PreviewSheetValues(_)
            | Job::ImportSheetValues { .. } => (&self.heavy, PROCESS_MEMORY_BYTES),
            Job::SqliteDiscover { .. } => (&self.heavy, SQLITE_PROCESS_MEMORY_BYTES),
            Job::Page { .. } | Job::Query { .. } => (&self.light, PROCESS_MEMORY_BYTES),
            Job::SqliteTest { .. } | Job::SqlitePage { .. } | Job::SqliteQuery { .. } => {
                (&self.light, SQLITE_PROCESS_MEMORY_BYTES)
            }
        };
        let _slot = tokio::select! {
            slot = slots.acquire() => slot.map_err(|_| WorkerError::Cancelled)?,
            () = cancel.cancelled() => return Err(WorkerError::Cancelled),
        };
        let request = JobRequest {
            work: dir.0.clone(),
            memory_bytes: DUCKDB_MEMORY_BYTES,
            job,
        };
        let input =
            serde_json::to_vec(&request).map_err(|error| WorkerError::Failed(error.to_string()))?;

        let program =
            program().ok_or_else(|| WorkerError::Failed(format!("{PROGRAM} is not installed")))?;
        let mut child = self
            .launcher
            .spawn(LaunchSpec {
                role: Role::Sandbox {
                    project_id: project.project_id,
                    project_gid: project.gid,
                },
                program,
                args: Vec::new(),
                cwd: dir.0.clone(),
                env: Vec::new(),
                limits: ResourceLimits {
                    wall_time,
                    cpu_seconds: wall_time.as_secs().saturating_mul(2).max(1),
                    memory_bytes: Some(process_memory),
                    // All jobs run as one user, so this counts the threads of all of them.
                    max_processes: 4096,
                    max_open_files: 512,
                    max_file_bytes: Some(MAX_OUTPUT_BYTES),
                },
            })
            .map_err(|error| WorkerError::Failed(error.to_string()))?;
        let (stdin, stdout, stderr) = (child.stdin(), child.stdout(), child.stderr());
        let (Some(mut stdin), Some(stdout), Some(mut stderr)) = (stdin, stdout, stderr) else {
            return Err(WorkerError::Failed("no pipe to the worker".to_owned()));
        };

        let exchange = async {
            let write = async move {
                // A worker that stopped early closes the pipe. Its status says why.
                let _ = stdin.write_all(&input).await;
            };
            let mut nowhere = tokio::io::sink();
            let drain = tokio::io::copy(&mut stderr, &mut nowhere);
            let ((), reply, _) = tokio::join!(write, read_reply(stdout), drain);
            if tokio::time::timeout(POST_STDOUT_EXIT_GRACE, child.exited())
                .await
                .is_err()
            {
                return Err(WorkerError::Failed(
                    "worker did not exit after closing stdout".to_owned(),
                ));
            }
            reply
        };
        let finished = tokio::select! {
            finished = exchange => finished,
            () = tokio::time::sleep(wall_time) => Err(WorkerError::Timeout),
            () = cancel.cancelled() => Err(WorkerError::Cancelled),
        };
        // Also after the worker ended, so that nothing that it started stays behind.
        let status = child.kill_tree().await;
        let reply = finished?;
        let status = status.map_err(|error| WorkerError::Failed(error.to_string()))?;
        if !status.success() {
            return Err(stopped(status));
        }
        serde_json::from_slice(&reply).map_err(|_| WorkerError::Failed("bad reply".to_owned()))
    }

    /// Runs a streaming query or preview job (`Job::Page`, `Job::Query`, `Job::SqlitePage`, or
    /// `Job::SqliteQuery`), reading stdout line by line below [`MAX_STREAM_LINE_BYTES`] and
    /// killing the worker as soon as `handler` stops.
    pub async fn run_stream(
        &self,
        project: &ProjectDir,
        dir: &JobDir,
        job: Job,
        wall_time: Duration,
        cancel: &CancellationToken,
        handler: &mut dyn StreamHandler,
    ) -> Result<(), StreamFailure> {
        let (slots, process_memory) = match job {
            Job::Page { .. } | Job::Query { .. } => (&self.light, PROCESS_MEMORY_BYTES),
            Job::SqlitePage { .. } | Job::SqliteQuery { .. } => {
                (&self.light, SQLITE_PROCESS_MEMORY_BYTES)
            }
            _ => {
                return Err(StreamFailure::Worker(WorkerError::Failed(
                    "job does not stream".to_owned(),
                )));
            }
        };
        let _slot = tokio::select! {
            slot = slots.acquire() => slot.map_err(|_| StreamFailure::Worker(WorkerError::Cancelled))?,
            () = cancel.cancelled() => return Err(StreamFailure::Worker(WorkerError::Cancelled)),
        };
        let request = JobRequest {
            work: dir.0.clone(),
            memory_bytes: DUCKDB_MEMORY_BYTES,
            job,
        };
        let input = serde_json::to_vec(&request)
            .map_err(|error| StreamFailure::Worker(WorkerError::Failed(error.to_string())))?;

        let program = program().ok_or_else(|| {
            StreamFailure::Worker(WorkerError::Failed(format!("{PROGRAM} is not installed")))
        })?;
        let child = self
            .launcher
            .spawn(LaunchSpec {
                role: Role::Sandbox {
                    project_id: project.project_id,
                    project_gid: project.gid,
                },
                program,
                args: Vec::new(),
                cwd: dir.0.clone(),
                env: Vec::new(),
                limits: ResourceLimits {
                    wall_time,
                    cpu_seconds: wall_time.as_secs().saturating_mul(2).max(1),
                    memory_bytes: Some(process_memory),
                    // All jobs run as one user, so this counts the threads of all of them.
                    max_processes: 4096,
                    max_open_files: 512,
                    max_file_bytes: Some(MAX_OUTPUT_BYTES),
                },
            })
            .map_err(|error| StreamFailure::Worker(WorkerError::Failed(error.to_string())))?;
        run_child_stream(child, input, wall_time, cancel, handler).await
    }
}

async fn run_child_stream(
    mut child: ChildHandle,
    input: Vec<u8>,
    wall_time: Duration,
    cancel: &CancellationToken,
    handler: &mut dyn StreamHandler,
) -> Result<(), StreamFailure> {
    let (stdin, stdout, stderr) = (child.stdin(), child.stdout(), child.stderr());
    let (Some(mut stdin), Some(stdout), Some(mut stderr)) = (stdin, stdout, stderr) else {
        return Err(StreamFailure::Worker(WorkerError::Failed(
            "no pipe to the worker".to_owned(),
        )));
    };

    let exchange = async {
        let mut reader = BufReader::with_capacity(64 * 1024, stdout);
        let pump = async {
            let _ = stdin.write_all(&input).await;
            drop(stdin);
            let mut nowhere = tokio::io::sink();
            let _ = tokio::io::copy(&mut stderr, &mut nowhere).await;
            futures_util::future::pending::<()>().await;
        };
        let outcome = tokio::select! {
            res = drive_stream(&mut reader, handler) => res,
            () = pump => unreachable!("pump pends forever"),
        }?;
        drop(reader);
        if outcome == StreamOutcome::Complete
            && tokio::time::timeout(POST_STDOUT_EXIT_GRACE, child.exited())
                .await
                .is_err()
        {
            return Err(StreamFailure::Worker(WorkerError::Failed(
                "worker did not exit after ending stream".to_owned(),
            )));
        }
        Ok(outcome)
    };

    let finished = tokio::select! {
        finished = exchange => finished,
        () = tokio::time::sleep(wall_time) => Err(StreamFailure::Worker(WorkerError::Timeout)),
        () = cancel.cancelled() => Err(StreamFailure::Worker(WorkerError::Cancelled)),
    };

    match finished {
        Ok(StreamOutcome::StoppedEarly) => {
            let _ = child.kill_tree().await;
            Ok(())
        }
        Ok(StreamOutcome::Complete) => {
            let status = child
                .kill_tree()
                .await
                .map_err(|error| StreamFailure::Worker(WorkerError::Failed(error.to_string())))?;
            if !status.success() {
                return Err(StreamFailure::Worker(stopped(status)));
            }
            Ok(())
        }
        Err(StreamFailure::Worker(WorkerError::Failed(msg))) => {
            let self_exited = child.has_exited();
            if let Ok(status) = child.kill_tree().await
                && self_exited
                && !status.success()
            {
                let mapped = stopped(status);
                if matches!(mapped, WorkerError::OutOfMemory | WorkerError::Timeout) {
                    return Err(StreamFailure::Worker(mapped));
                }
            }
            Err(StreamFailure::Worker(WorkerError::Failed(msg)))
        }
        Err(err) => {
            let _ = child.kill_tree().await;
            Err(err)
        }
    }
}

pub trait StreamHandler: Send {
    fn on_columns<'a>(
        &'a mut self,
        columns: Vec<ColumnInfo>,
    ) -> BoxFuture<'a, Result<(), ConnectorError>>;

    fn on_row_estimate(&mut self, _estimate: Option<u64>) {}

    /// The marker of the row that comes next, when its page can go on by key.
    fn on_marker(&mut self, _marker: String) {}

    fn row_byte_cap(&self) -> usize {
        MAX_STREAM_LINE_BYTES
    }

    fn on_row_line<'a>(&'a mut self, line: &'a [u8])
    -> BoxFuture<'a, Result<Flow, ConnectorError>>;

    fn on_row_exceeded_cap<'a>(&'a mut self) -> BoxFuture<'a, Result<Flow, ConnectorError>>;
}

#[derive(Debug)]
pub enum StreamFailure {
    Worker(WorkerError),
    RowTooLarge,
    QueryError {
        kind: QueryErrorKind,
        message: String,
        position: Option<ErrorPosition>,
    },
    FileError(FileError),
    SqliteError(SqliteError),
    Sink(ConnectorError),
}

#[derive(Debug, PartialEq, Eq)]
enum StreamOutcome {
    Complete,
    StoppedEarly,
}

enum FirstStreamLine {
    Header(StreamHeader),
    End(StreamEnd),
}

impl<'de> Deserialize<'de> for FirstStreamLine {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct FirstLineVisitor;

        impl<'de> Visitor<'de> for FirstLineVisitor {
            type Value = FirstStreamLine;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a stream header or end marker object")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let Some(first_key) = map.next_key::<String>()? else {
                    return Err(de::Error::missing_field("columns"));
                };
                if first_key == "columns" || first_key == "row_estimate" {
                    let mut columns: Option<Vec<ColumnInfo>> = None;
                    let mut row_estimate: Option<Option<u64>> = None;
                    let mut key = first_key;
                    loop {
                        match key.as_str() {
                            "columns" => {
                                if columns.is_some() {
                                    return Err(de::Error::duplicate_field("columns"));
                                }
                                columns = Some(map.next_value()?);
                            }
                            "row_estimate" => {
                                if row_estimate.is_some() {
                                    return Err(de::Error::duplicate_field("row_estimate"));
                                }
                                row_estimate = Some(map.next_value()?);
                            }
                            other => {
                                return Err(de::Error::unknown_field(
                                    other,
                                    &["columns", "row_estimate"],
                                ));
                            }
                        }
                        let Some(next) = map.next_key::<String>()? else {
                            break;
                        };
                        key = next;
                    }
                    let columns = columns.ok_or_else(|| de::Error::missing_field("columns"))?;
                    return Ok(FirstStreamLine::Header(StreamHeader {
                        columns,
                        row_estimate: row_estimate.flatten(),
                    }));
                }

                // Must be a StreamEnd: stream fields without untagged Content buffering.
                #[derive(Clone, Copy, PartialEq, Eq)]
                enum EndTag {
                    Ok,
                    QueryError,
                    FileError,
                    SqliteError,
                }
                let mut tag: Option<EndTag> = None;
                let mut message: Option<String> = None;
                let mut kind: Option<QueryErrorKind> = None;
                let mut position: Option<Option<ErrorPosition>> = None;
                let mut raw_error: Option<Box<serde_json::value::RawValue>> = None;

                let mut key = first_key;
                loop {
                    match key.as_str() {
                        "end" => {
                            if tag.is_some() {
                                return Err(de::Error::duplicate_field("end"));
                            }
                            let val = map.next_value::<String>()?;
                            let parsed = match val.as_str() {
                                "ok" => EndTag::Ok,
                                "query_error" => EndTag::QueryError,
                                "file_error" => EndTag::FileError,
                                "sqlite_error" => EndTag::SqliteError,
                                _ => {
                                    return Err(de::Error::unknown_variant(
                                        &val,
                                        &["ok", "query_error", "file_error", "sqlite_error"],
                                    ));
                                }
                            };
                            if parsed == EndTag::Ok
                                && (message.is_some()
                                    || kind.is_some()
                                    || position.is_some()
                                    || raw_error.is_some())
                            {
                                return Err(de::Error::custom(
                                    "unexpected field for ok end marker",
                                ));
                            }
                            tag = Some(parsed);
                        }
                        "message" => {
                            if matches!(
                                tag,
                                Some(EndTag::Ok | EndTag::FileError | EndTag::SqliteError)
                            ) {
                                return Err(de::Error::unknown_field("message", &["end"]));
                            }
                            if message.is_some() {
                                return Err(de::Error::duplicate_field("message"));
                            }
                            message = Some(map.next_value()?);
                        }
                        "kind" => {
                            if matches!(
                                tag,
                                Some(EndTag::Ok | EndTag::FileError | EndTag::SqliteError)
                            ) {
                                return Err(de::Error::unknown_field("kind", &["end"]));
                            }
                            if kind.is_some() {
                                return Err(de::Error::duplicate_field("kind"));
                            }
                            kind = Some(map.next_value()?);
                        }
                        "position" => {
                            if matches!(
                                tag,
                                Some(EndTag::Ok | EndTag::FileError | EndTag::SqliteError)
                            ) {
                                return Err(de::Error::unknown_field("position", &["end"]));
                            }
                            if position.is_some() {
                                return Err(de::Error::duplicate_field("position"));
                            }
                            position = Some(map.next_value()?);
                        }
                        "error" => {
                            if matches!(tag, Some(EndTag::Ok | EndTag::QueryError)) {
                                return Err(de::Error::unknown_field("error", &["end"]));
                            }
                            if raw_error.is_some() {
                                return Err(de::Error::duplicate_field("error"));
                            }
                            raw_error = Some(map.next_value()?);
                        }
                        other => {
                            return Err(de::Error::unknown_field(
                                other,
                                &["columns", "end", "message", "kind", "position", "error"],
                            ));
                        }
                    }

                    let Some(next) = map.next_key::<String>()? else {
                        break;
                    };
                    key = next;
                }

                let end = match tag.ok_or_else(|| de::Error::missing_field("end"))? {
                    EndTag::Ok => StreamEnd::Ok {},
                    EndTag::QueryError => StreamEnd::QueryError {
                        message: message.ok_or_else(|| de::Error::missing_field("message"))?,
                        kind: kind.unwrap_or_default(),
                        position: position.flatten(),
                    },
                    EndTag::FileError => {
                        let raw = raw_error.ok_or_else(|| de::Error::missing_field("error"))?;
                        let error: FileError =
                            serde_json::from_str(raw.get()).map_err(de::Error::custom)?;
                        StreamEnd::FileError { error }
                    }
                    EndTag::SqliteError => {
                        let raw = raw_error.ok_or_else(|| de::Error::missing_field("error"))?;
                        let error: SqliteError =
                            serde_json::from_str(raw.get()).map_err(de::Error::custom)?;
                        StreamEnd::SqliteError { error }
                    }
                };
                Ok(FirstStreamLine::End(end))
            }
        }

        deserializer.deserialize_map(FirstLineVisitor)
    }
}

async fn read_line_bounded(
    reader: &mut (impl AsyncBufRead + Unpin),
    buf: &mut Vec<u8>,
    max_bytes: usize,
    include_newline: bool,
) -> Result<Option<()>, StreamFailure> {
    buf.clear();
    loop {
        let avail = reader
            .fill_buf()
            .await
            .map_err(|err| StreamFailure::Worker(WorkerError::Failed(err.to_string())))?;
        if avail.is_empty() {
            if buf.is_empty() {
                return Ok(None);
            }
            return Err(StreamFailure::Worker(WorkerError::Failed(
                "worker stream ended before newline".to_owned(),
            )));
        }
        if let Some(pos) = avail.iter().position(|&b| b == b'\n') {
            let line_total = buf.len().saturating_add(pos).saturating_add(1);
            if line_total > max_bytes {
                return Err(StreamFailure::RowTooLarge);
            }
            if include_newline {
                buf.extend_from_slice(&avail[..=pos]);
            } else {
                buf.extend_from_slice(&avail[..pos]);
            }
            reader.consume(pos + 1);
            return Ok(Some(()));
        }
        if buf.len().saturating_add(avail.len()) >= max_bytes {
            return Err(StreamFailure::RowTooLarge);
        }
        buf.extend_from_slice(avail);
        let consumed = avail.len();
        reader.consume(consumed);
    }
}

async fn ensure_no_trailing_output(
    reader: &mut (impl AsyncBufRead + Unpin),
) -> Result<(), StreamFailure> {
    let mut byte = [0u8; 1];
    let n = reader
        .read(&mut byte)
        .await
        .map_err(|err| StreamFailure::Worker(WorkerError::Failed(err.to_string())))?;
    if n > 0 {
        return Err(StreamFailure::Worker(WorkerError::Failed(
            "unexpected worker output after stream end".to_owned(),
        )));
    }
    Ok(())
}

fn map_stream_end(end: StreamEnd) -> Result<StreamOutcome, StreamFailure> {
    match end {
        StreamEnd::Ok {} => Ok(StreamOutcome::Complete),
        StreamEnd::QueryError {
            kind,
            message,
            position,
        } => Err(StreamFailure::QueryError {
            kind,
            message,
            position,
        }),
        StreamEnd::FileError { error } => Err(StreamFailure::FileError(error)),
        StreamEnd::SqliteError { error } => Err(StreamFailure::SqliteError(error)),
    }
}

async fn drive_stream(
    reader: &mut (impl AsyncBufRead + Unpin),
    handler: &mut dyn StreamHandler,
) -> Result<StreamOutcome, StreamFailure> {
    let mut line_buf = Vec::new();
    let Some(()) =
        read_line_bounded(reader, &mut line_buf, MAX_STREAM_CONTROL_LINE_BYTES, false).await?
    else {
        return Err(StreamFailure::Worker(WorkerError::Failed(
            "worker stream produced no output".to_owned(),
        )));
    };
    if !line_buf.starts_with(b"{") {
        return Err(StreamFailure::Worker(WorkerError::Failed(
            "worker stream header must be a JSON object".to_owned(),
        )));
    }
    match serde_json::from_slice::<FirstStreamLine>(&line_buf) {
        Ok(FirstStreamLine::Header(header)) => {
            handler.on_row_estimate(header.row_estimate);
            handler
                .on_columns(header.columns)
                .await
                .map_err(StreamFailure::Sink)?;
        }
        Ok(FirstStreamLine::End(StreamEnd::Ok {})) => {
            return Err(StreamFailure::Worker(WorkerError::Failed(
                "worker stream ended before columns".to_owned(),
            )));
        }
        Ok(FirstStreamLine::End(end)) => {
            ensure_no_trailing_output(reader).await?;
            return map_stream_end(end);
        }
        Err(_) => {
            return Err(StreamFailure::Worker(WorkerError::Failed(
                "invalid worker stream header".to_owned(),
            )));
        }
    }

    loop {
        let first_byte = {
            let avail = reader
                .fill_buf()
                .await
                .map_err(|err| StreamFailure::Worker(WorkerError::Failed(err.to_string())))?;
            if avail.is_empty() {
                break;
            }
            avail[0]
        };

        if first_byte == b'[' {
            let cap = handler.row_byte_cap().min(MAX_STREAM_LINE_BYTES);
            if cap == 0 {
                match handler.on_row_exceeded_cap().await {
                    Ok(Flow::Stop) | Ok(Flow::More) => return Ok(StreamOutcome::StoppedEarly),
                    Err(err) => return Err(StreamFailure::Sink(err)),
                }
            }
            match read_line_bounded(reader, &mut line_buf, cap, true).await {
                Ok(Some(())) => match handler.on_row_line(&line_buf).await {
                    Ok(Flow::More) => {}
                    Ok(Flow::Stop) => return Ok(StreamOutcome::StoppedEarly),
                    Err(err) => return Err(StreamFailure::Sink(err)),
                },
                Ok(None) => break,
                Err(StreamFailure::RowTooLarge) => match handler.on_row_exceeded_cap().await {
                    Ok(Flow::Stop) => return Ok(StreamOutcome::StoppedEarly),
                    Ok(Flow::More) => return Err(StreamFailure::RowTooLarge),
                    Err(err) => return Err(StreamFailure::Sink(err)),
                },
                Err(err) => return Err(err),
            }
        } else if first_byte == b'{' {
            let Some(()) =
                read_line_bounded(reader, &mut line_buf, MAX_STREAM_CONTROL_LINE_BYTES, false)
                    .await?
            else {
                break;
            };
            if line_buf.starts_with(b"{\"marker\":") {
                let line: StreamMarker = serde_json::from_slice(&line_buf).map_err(|_| {
                    StreamFailure::Worker(WorkerError::Failed(
                        "invalid worker stream marker".to_owned(),
                    ))
                })?;
                handler.on_marker(line.marker);
                continue;
            }
            let end: StreamEnd = serde_json::from_slice(&line_buf).map_err(|_| {
                StreamFailure::Worker(WorkerError::Failed(
                    "invalid worker stream end marker".to_owned(),
                ))
            })?;
            ensure_no_trailing_output(reader).await?;
            return map_stream_end(end);
        } else {
            return Err(StreamFailure::Worker(WorkerError::Failed(
                "malformed worker stream line".to_owned(),
            )));
        }
    }

    Err(StreamFailure::Worker(WorkerError::Failed(
        "worker stream ended without an end marker".to_owned(),
    )))
}

async fn read_reply(mut stdout: impl AsyncRead + Unpin) -> Result<Vec<u8>, WorkerError> {
    let mut reply = Vec::new();
    (&mut stdout)
        .take(MAX_REPLY_BYTES)
        .read_to_end(&mut reply)
        .await?;
    // Read the rest too, so that the worker can end.
    let rest = tokio::io::copy(&mut stdout, &mut tokio::io::sink()).await?;
    if rest > 0 {
        return Err(WorkerError::Failed("the reply is too large".to_owned()));
    }
    Ok(reply)
}

fn stopped(status: ExitStatus) -> WorkerError {
    use rustix::process::Signal;

    let signal = |signal: Signal| status.signal() == Some(signal.as_raw());
    // Rust and C++ abort when there is no memory left. The kernel kills.
    if signal(Signal::ABORT) || signal(Signal::KILL) {
        WorkerError::OutOfMemory
    } else if signal(Signal::XCPU) {
        WorkerError::Timeout
    } else {
        WorkerError::Failed(status.to_string())
    }
}

/// The worker is installed next to the runner. Tests run from a folder some levels below the one
/// of the programs.
fn program() -> Option<PathBuf> {
    let exe = env::current_exe().ok()?;
    exe.ancestors()
        .skip(1)
        .take(6)
        .map(|folder| folder.join(PROGRAM))
        .find(|path| path.is_file())
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use data2dash_protocol::sources::CanonicalType;
    use tokio::io::{AsyncWriteExt, BufReader};

    use super::*;
    use crate::connectors::{
        CollectSink, QueryColumn, ResultLimits, ResultSink, validate_json_row_line,
    };

    struct TestHandler {
        columns: Vec<QueryColumn>,
        sink: CollectSink,
    }

    impl StreamHandler for TestHandler {
        fn on_columns<'a>(
            &'a mut self,
            columns: Vec<ColumnInfo>,
        ) -> BoxFuture<'a, Result<(), ConnectorError>> {
            Box::pin(async move {
                let cols: Vec<QueryColumn> = columns
                    .into_iter()
                    .map(|c| QueryColumn {
                        name: c.name,
                        data_type: c.data_type,
                        canonical_type: c.canonical_type,
                        precision: None,
                        scale: None,
                    })
                    .collect();
                self.columns = cols.clone();
                self.sink.columns(cols).await
            })
        }

        fn row_byte_cap(&self) -> usize {
            self.sink.row_byte_cap()
        }

        fn on_row_line<'a>(
            &'a mut self,
            line: &'a [u8],
        ) -> BoxFuture<'a, Result<Flow, ConnectorError>> {
            Box::pin(async move {
                validate_json_row_line(line, self.columns.len()).map_err(|msg| {
                    ConnectorError::new(
                        data2dash_protocol::sources::ConnectorErrorCode::Internal,
                        msg,
                    )
                })?;
                self.sink.row_json(line).await
            })
        }

        fn on_row_exceeded_cap<'a>(&'a mut self) -> BoxFuture<'a, Result<Flow, ConnectorError>> {
            Box::pin(async move { self.sink.row_exceeded_cap().await })
        }
    }

    fn read_vm_hwm_kib() -> u64 {
        fs::read_to_string("/proc/self/status")
            .ok()
            .and_then(|s| {
                s.lines()
                    .find(|l| l.starts_with("VmHWM:"))
                    .and_then(|l| l.split_whitespace().nth(1))
                    .and_then(|v| v.parse().ok())
            })
            .unwrap_or(0)
    }

    fn handler(max_rows: u64) -> TestHandler {
        TestHandler {
            columns: Vec::new(),
            sink: CollectSink::new(ResultLimits {
                max_rows,
                ..ResultLimits::default()
            }),
        }
    }

    #[tokio::test]
    async fn hostile_worker_line_without_newline_fails() {
        let mut h = handler(100);
        let mut reader = BufReader::new(Cursor::new(b"{\"columns\":[]}".as_slice()));
        let err = drive_stream(&mut reader, &mut h).await.unwrap_err();
        assert!(matches!(err, StreamFailure::Worker(WorkerError::Failed(_))));
    }

    #[tokio::test]
    async fn hostile_worker_missing_end_line_fails() {
        let mut h = handler(100);
        let payload =
            b"{\"columns\":[{\"name\":\"n\",\"data_type\":\"INT\",\"canonical_type\":\"int64\"}]}\n[1]\n";
        let mut reader = BufReader::new(Cursor::new(payload.as_slice()));
        let err = drive_stream(&mut reader, &mut h).await.unwrap_err();
        assert!(matches!(err, StreamFailure::Worker(WorkerError::Failed(_))));
    }

    #[tokio::test]
    async fn hostile_worker_too_many_cells_fails() {
        let mut h = handler(100);
        let payload =
            b"{\"columns\":[{\"name\":\"n\",\"data_type\":\"INT\",\"canonical_type\":\"int64\"}]}\n[1,2]\n{\"end\":\"ok\"}\n";
        let mut reader = BufReader::new(Cursor::new(payload.as_slice()));
        let err = drive_stream(&mut reader, &mut h).await.unwrap_err();
        assert!(matches!(err, StreamFailure::Sink(_)));
    }

    #[tokio::test]
    async fn hostile_worker_output_after_end_fails() {
        let mut h = handler(100);
        let payload = b"{\"columns\":[]}\n{\"end\":\"ok\"}\nextra\n";
        let mut reader = BufReader::new(Cursor::new(payload.as_slice()));
        let err = drive_stream(&mut reader, &mut h).await.unwrap_err();
        assert!(matches!(err, StreamFailure::Worker(WorkerError::Failed(_))));
    }

    #[tokio::test]
    async fn hostile_worker_32_mib_of_empty_arrays_stops_without_allocating_millions() {
        let start_kib = read_vm_hwm_kib();
        let (mut writer, reader) = tokio::io::duplex(64 * 1024);
        let feed = tokio::spawn(async move {
            let header =
                b"{\"columns\":[{\"name\":\"n\",\"data_type\":\"INT\",\"canonical_type\":\"int64\"}]}\n";
            if writer.write_all(header).await.is_err() {
                return;
            }
            if writer.write_all(b"[1,").await.is_err() {
                return;
            }
            let chunk = "[],".repeat(4096);
            let mut written = 3usize;
            while written + chunk.len() + 2 < 32 * 1024 * 1024 {
                if writer.write_all(chunk.as_bytes()).await.is_err() {
                    return;
                }
                written += chunk.len();
            }
            let _ = writer.write_all(b"[]]\n{\"end\":\"ok\"}\n").await;
        });

        let mut h = handler(100);
        let mut reader = BufReader::new(reader);
        let err = drive_stream(&mut reader, &mut h).await.unwrap_err();
        drop(reader);
        let _ = feed.await;
        assert!(matches!(err, StreamFailure::Sink(_)), "got {err:?}");
        let delta_kib = read_vm_hwm_kib().saturating_sub(start_kib);
        assert!(delta_kib < 100 * 1024, "delta too high: {delta_kib} KiB");
    }

    #[tokio::test]
    async fn hostile_worker_line_over_32_mib_fails_as_row_too_large() {
        let (mut writer, reader) = tokio::io::duplex(64 * 1024);
        let feed = tokio::spawn(async move {
            let _ = writer
                .write_all(
                    b"{\"columns\":[{\"name\":\"s\",\"data_type\":\"TEXT\",\"canonical_type\":\"text\"}]}\n[\"",
                )
                .await;
            let chunk = vec![b'x'; 64 * 1024];
            for _ in 0..520 {
                if writer.write_all(&chunk).await.is_err() {
                    return;
                }
            }
            let _ = writer.write_all(b"\"]\n").await;
        });

        let mut h = handler(100);
        let mut reader = BufReader::new(reader);
        let err = drive_stream(&mut reader, &mut h).await.unwrap_err();
        drop(reader);
        let _ = feed.await;
        assert!(
            matches!(
                err,
                StreamFailure::RowTooLarge
                    | StreamFailure::Sink(ConnectorError {
                        code: data2dash_protocol::sources::ConnectorErrorCode::RowTooLarge,
                        ..
                    })
            ),
            "got {err:?}"
        );
    }

    #[tokio::test]
    async fn stream_stops_early_on_flow_stop() {
        let mut h = handler(1);
        let payload =
            b"{\"columns\":[{\"name\":\"n\",\"data_type\":\"INT\",\"canonical_type\":\"int64\"}]}\n[1]\n[2]\n[3]\n{\"end\":\"ok\"}\n";
        let mut reader = BufReader::new(Cursor::new(payload.as_slice()));
        let outcome = drive_stream(&mut reader, &mut h).await.unwrap();
        assert_eq!(outcome, StreamOutcome::StoppedEarly);
        assert_eq!(h.sink.rows.len(), 1);
        assert_eq!(h.sink.columns[0].canonical_type, CanonicalType::Int64);
    }

    #[tokio::test]
    async fn hostile_worker_closes_stdout_without_exiting_is_killed_and_reaped() {
        use crate::launcher::UserSwitch;
        use crate::layout::DataLayout;

        let dir = std::env::temp_dir().join(format!("d2d-worker-i4-{}", Uuid::now_v7()));
        fs::create_dir_all(&dir).unwrap();
        let layout = DataLayout::init(&dir, None).unwrap();
        let launcher = Launcher::new(layout.clone(), UserSwitch::CurrentUser);
        let pid_file = layout.agent_tmp_dir().join("grandchild.pid");
        let script = format!(
            "(trap '' TERM; exec sleep 30) >/dev/null 2>&1 & echo $! > {}; \
             printf '{{\"columns\":[]}}\\n{{\"end\":\"ok\"}}\\n'; \
             exec >&-; \
             sleep 30",
            pid_file.display()
        );
        let mut limits = ResourceLimits::sandbox_default();
        limits.max_processes = 4096;
        let child = launcher
            .spawn(LaunchSpec {
                role: Role::Agent,
                program: PathBuf::from("/bin/sh"),
                args: vec!["-c".into(), script],
                cwd: layout.agent_tmp_dir(),
                env: Vec::new(),
                limits,
            })
            .unwrap();
        let child_pid = child.pid().unwrap();

        let mut h = handler(100);
        let res = tokio::time::timeout(
            Duration::from_secs(5),
            run_child_stream(
                child,
                Vec::new(),
                Duration::from_secs(30),
                &CancellationToken::new(),
                &mut h,
            ),
        )
        .await;
        let grandchild_pid = fs::read_to_string(&pid_file).ok();
        let _ = fs::remove_dir_all(&dir);

        let err = res
            .expect("worker closing stdout without exiting must be killed and reaped quickly")
            .unwrap_err();
        assert!(matches!(err, StreamFailure::Worker(WorkerError::Failed(_))));

        if let Some(pid_text) = grandchild_pid {
            assert_process_gone(pid_text.trim());
        }
        let child_stat = PathBuf::from("/proc")
            .join(child_pid.to_string())
            .join("stat");
        assert!(
            fs::read_to_string(&child_stat).is_err(),
            "child {child_pid} must be reaped"
        );
    }

    fn assert_process_gone(pid: &str) {
        let stat = PathBuf::from("/proc").join(pid).join("stat");
        let started = std::time::Instant::now();
        loop {
            match fs::read_to_string(&stat) {
                Ok(line)
                    if !line
                        .rsplit_once(") ")
                        .is_some_and(|(_, s)| s.starts_with('Z')) =>
                {
                    assert!(
                        started.elapsed() < Duration::from_secs(1),
                        "grandchild process {pid} must be gone"
                    );
                    std::thread::sleep(Duration::from_millis(20));
                }
                _ => return,
            }
        }
    }

    #[tokio::test]
    async fn hostile_worker_past_limit_kills_group_and_reaps() {
        use crate::launcher::UserSwitch;
        use crate::layout::DataLayout;

        let dir = std::env::temp_dir().join(format!("d2d-worker-i4-limit-{}", Uuid::now_v7()));
        fs::create_dir_all(&dir).unwrap();
        let layout = DataLayout::init(&dir, None).unwrap();
        let launcher = Launcher::new(layout.clone(), UserSwitch::CurrentUser);
        let pid_file = layout.agent_tmp_dir().join("stubborn.pid");
        let script = format!(
            "trap 'exit 0' TERM; \
             (trap '' TERM; exec sleep 30) >/dev/null 2>&1 & echo $! > {}; \
             wait",
            pid_file.display()
        );
        let mut limits = ResourceLimits::sandbox_default();
        limits.max_processes = 4096;
        let child = launcher
            .spawn(LaunchSpec {
                role: Role::Agent,
                program: PathBuf::from("/bin/sh"),
                args: vec!["-c".into(), script],
                cwd: layout.agent_tmp_dir(),
                env: Vec::new(),
                limits,
            })
            .unwrap();
        let child_pid = child.pid().unwrap();

        let mut h = handler(100);
        let res = tokio::time::timeout(
            Duration::from_secs(4),
            run_child_stream(
                child,
                Vec::new(),
                Duration::from_millis(200),
                &CancellationToken::new(),
                &mut h,
            ),
        )
        .await;
        let grandchild_pid = fs::read_to_string(&pid_file).ok();
        let _ = fs::remove_dir_all(&dir);

        let err = res
            .expect("worker passing wall time limit must be killed and reaped quickly")
            .unwrap_err();
        assert!(matches!(err, StreamFailure::Worker(WorkerError::Timeout)));
        if let Some(pid_text) = grandchild_pid {
            assert_process_gone(pid_text.trim());
        }
        let child_stat = PathBuf::from("/proc")
            .join(child_pid.to_string())
            .join("stat");
        assert!(
            fs::read_to_string(&child_stat).is_err(),
            "child {child_pid} must be reaped"
        );
    }

    static HOSTILE_MEM_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    async fn assert_hostile_control_bounded<F, Fut>(name: &str, writer_fn: F)
    where
        F: FnOnce(tokio::io::DuplexStream) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = ()> + Send + 'static,
    {
        let _guard = HOSTILE_MEM_LOCK.lock().await;
        let start_kib = read_vm_hwm_kib();
        let (writer, reader) = tokio::io::duplex(64 * 1024);
        let feed = tokio::spawn(writer_fn(writer));
        let mut h = handler(100);
        let mut reader = BufReader::new(reader);
        let err = drive_stream(&mut reader, &mut h).await.unwrap_err();
        drop(reader);
        let _ = feed.await;
        assert!(
            matches!(err, StreamFailure::RowTooLarge | StreamFailure::Worker(_)),
            "{name}: unexpected outcome {err:?}"
        );
        let delta_kib = read_vm_hwm_kib().saturating_sub(start_kib);
        println!(
            "hostile_worker[{name}]: delta={:.1}MiB",
            delta_kib as f64 / 1024.0
        );
        assert!(
            delta_kib < 8 * 1024,
            "{name}: peak delta too high: {delta_kib} KiB"
        );
    }

    #[tokio::test]
    async fn hostile_worker_header_unknown_field_31_mib_stays_bounded() {
        assert_hostile_control_bounded("unknown_header_field", |mut writer| async move {
            if writer.write_all(b"{\"x\":[").await.is_err() {
                return;
            }
            let chunk = "0,".repeat(16 * 1024);
            let mut written = 6usize;
            while written + chunk.len() + 3 < 31 * 1024 * 1024 {
                if writer.write_all(chunk.as_bytes()).await.is_err() {
                    return;
                }
                written += chunk.len();
            }
            let _ = writer.write_all(b"0]}\n{\"end\":\"ok\"}\n").await;
        })
        .await;
    }

    #[tokio::test]
    async fn hostile_worker_header_columns_nested_arrays_31_mib_stays_bounded() {
        assert_hostile_control_bounded("columns_nested_arrays", |mut writer| async move {
            if writer.write_all(b"{\"columns\":[").await.is_err() {
                return;
            }
            let chunk = "[],".repeat(8 * 1024);
            let mut written = 12usize;
            while written + chunk.len() + 4 < 31 * 1024 * 1024 {
                if writer.write_all(chunk.as_bytes()).await.is_err() {
                    return;
                }
                written += chunk.len();
            }
            let _ = writer.write_all(b"[]]}\n{\"end\":\"ok\"}\n").await;
        })
        .await;
    }

    #[tokio::test]
    async fn hostile_worker_end_line_unknown_field_31_mib_stays_bounded() {
        assert_hostile_control_bounded("end_unknown_field", |mut writer| async move {
            if writer
                .write_all(b"{\"columns\":[]}\n{\"end\":\"ok\",\"x\":[")
                .await
                .is_err()
            {
                return;
            }
            let chunk = "0,".repeat(16 * 1024);
            let mut written = 18usize;
            while written + chunk.len() + 3 < 31 * 1024 * 1024 {
                if writer.write_all(chunk.as_bytes()).await.is_err() {
                    return;
                }
                written += chunk.len();
            }
            let _ = writer.write_all(b"0]}\n").await;
        })
        .await;
    }

    #[tokio::test]
    async fn hostile_worker_one_array_cell_31_mib_of_nested_singletons_stays_bounded() {
        let _guard = HOSTILE_MEM_LOCK.lock().await;
        let start_kib = read_vm_hwm_kib();
        let (mut writer, reader) = tokio::io::duplex(64 * 1024);
        let feed = tokio::spawn(async move {
            let header = b"{\"columns\":[{\"name\":\"a\",\"data_type\":\"LIST\",\"canonical_type\":\"array\"}]}\n";
            if writer.write_all(header).await.is_err() {
                return;
            }
            if writer.write_all(b"[[").await.is_err() {
                return;
            }
            let chunk = "[1],".repeat(4096);
            let mut written = 2usize;
            while written + chunk.len() + 6 < 31 * 1024 * 1024 {
                if writer.write_all(chunk.as_bytes()).await.is_err() {
                    return;
                }
                written += chunk.len();
            }
            let _ = writer.write_all(b"[1]]]\n{\"end\":\"ok\"}\n").await;
        });

        let mut h = TestHandler {
            columns: Vec::new(),
            sink: CollectSink::new(ResultLimits {
                max_rows: 100,
                max_bytes: 32 * 1024 * 1024,
                ..ResultLimits::default()
            }),
        };
        let mut reader = BufReader::new(reader);
        let _ = drive_stream(&mut reader, &mut h).await;
        drop(reader);
        let _ = feed.await;
        let delta_kib = read_vm_hwm_kib().saturating_sub(start_kib);
        println!(
            "hostile_worker[nested_singletons_31mib]: delta={:.1}MiB",
            delta_kib as f64 / 1024.0
        );
        assert!(
            delta_kib < 100 * 1024,
            "nested singleton array cell exceeded 100 MiB delta: {delta_kib} KiB"
        );
    }

    #[tokio::test]
    async fn hostile_worker_deep_nesting_empty_texts_and_nulls_stay_bounded() {
        // 1. Deep nesting past 32 levels fails cleanly.
        let mut deep = String::from(
            "{\"columns\":[{\"name\":\"a\",\"data_type\":\"LIST\",\"canonical_type\":\"array\"}]}\n[",
        );
        for _ in 0..35 {
            deep.push('[');
        }
        deep.push('1');
        for _ in 0..35 {
            deep.push(']');
        }
        deep.push_str("]\n{\"end\":\"ok\"}\n");
        let mut h_deep = handler(100);
        let mut reader = BufReader::new(Cursor::new(deep.as_bytes()));
        let err = drive_stream(&mut reader, &mut h_deep).await.unwrap_err();
        assert!(matches!(err, StreamFailure::Sink(_)), "got {err:?}");

        // 2. Many empty texts and many NULLs just under 32 MiB stay bounded without value trees.
        let _guard = HOSTILE_MEM_LOCK.lock().await;
        for (label, elem) in [("many_empty_texts", "\"\","), ("many_nulls", "null,")] {
            let start_kib = read_vm_hwm_kib();
            let elem_owned = elem.to_owned();
            let (mut writer, reader) = tokio::io::duplex(64 * 1024);
            let feed = tokio::spawn(async move {
                let header = b"{\"columns\":[{\"name\":\"a\",\"data_type\":\"LIST\",\"canonical_type\":\"array\"}]}\n";
                if writer.write_all(header).await.is_err() {
                    return;
                }
                if writer.write_all(b"[[").await.is_err() {
                    return;
                }
                let chunk = elem_owned.repeat(4096);
                let mut written = 2usize;
                while written + chunk.len() + 10 < 31 * 1024 * 1024 {
                    if writer.write_all(chunk.as_bytes()).await.is_err() {
                        return;
                    }
                    written += chunk.len();
                }
                let _ = writer.write_all(b"null]]\n{\"end\":\"ok\"}\n").await;
            });
            let mut h = TestHandler {
                columns: Vec::new(),
                sink: CollectSink::new(ResultLimits {
                    max_rows: 100,
                    max_bytes: 32 * 1024 * 1024,
                    ..ResultLimits::default()
                }),
            };
            let mut reader = BufReader::new(reader);
            drive_stream(&mut reader, &mut h).await.unwrap();
            drop(reader);
            let _ = feed.await;
            let delta_kib = read_vm_hwm_kib().saturating_sub(start_kib);
            println!(
                "hostile_worker[{label}]: delta={:.1}MiB",
                delta_kib as f64 / 1024.0
            );
            assert!(
                delta_kib < 100 * 1024,
                "{label}: delta too high: {delta_kib} KiB"
            );
        }
    }
}
