//! SQLite connector: runs all SQLite file parsing and queries inside `data2dash-worker` as the
//! sandbox user. Supports both #21 uploaded files (`file_id`) and read-only `/data/import` files
//! (`path`).

pub mod import_dir;

use std::{
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use data2dash_protocol::{
    files::{FileFormat, FileStatus},
    preview::SORT_NOT_ALLOWED,
    sources::{
        CatalogHierarchy, ConnectorCategory, ConnectorDescriptor, ConnectorErrorCode,
        DiscoverSummary, FieldGroup, FieldKind, FieldSpec, FieldValidation, FileInputSpec,
        SourceWarning, SqlDialect, TestSourceAnswer, WarningCode, WarningSeverity,
    },
    worker::{ColumnInfo, Job, Param, Reply, SqliteError, SqliteErrorKind},
};
use data2dash_sqlguard::Dialect;
use futures_util::future::BoxFuture;
use serde_json::Value;
use uuid::Uuid;

use self::import_dir::{resolve_import_path, validate_relative_path};
use super::{
    CollectSink, Connector, ConnectorContext, ConnectorError, DiscoverSink, Flow,
    MAX_PREVIEW_OFFSET, PageCursor, PreviewPage, PreviewRequest, QueryColumn, QueryParam,
    QueryRequest, ResultColumn, ResultSink, SortDirection, validate_json_row_line,
};
use crate::{
    files::{Files, store},
    projects::ProjectDir,
    worker::{JobDir, StreamFailure, StreamHandler, WorkerError},
};

const TEST_TIMEOUT: Duration = Duration::from_secs(10);
const DISCOVER_TIMEOUT: Duration = Duration::from_secs(120);
const PAGE_TIMEOUT: Duration = Duration::from_secs(30);

pub struct SqliteConnector {
    files: Arc<Files>,
    import_dir: PathBuf,
}

impl SqliteConnector {
    #[must_use]
    pub fn new(files: Arc<Files>) -> Self {
        let import_dir = files.import_dir().to_path_buf();
        Self { files, import_dir }
    }

    #[must_use]
    pub fn with_import_dir(files: Arc<Files>, import_dir: PathBuf) -> Self {
        Self { files, import_dir }
    }

    fn resolve_target(
        &self,
        config: &Value,
        project_dir: Option<&ProjectDir>,
        project_id: Uuid,
    ) -> Result<(ResolvedTarget, Option<ProjectDir>), ConnectorError> {
        let source = SqliteSource::parse(config)?;
        match source {
            SqliteSource::Upload(file_id) => {
                let project = project_dir.ok_or_else(not_found_upload)?;
                let state = store::load(project, file_id)
                    .map_err(|_| internal("cannot read the state of the uploaded file"))?
                    .filter(|state| {
                        state.format == FileFormat::Sqlite && state.status == FileStatus::Uploaded
                    })
                    .ok_or_else(not_found_upload)?;
                let path = store::original(project, &state);
                Ok((
                    ResolvedTarget {
                        path,
                        sidecars: Vec::new(),
                        expected_id: None,
                        uploaded_file: Some(file_id),
                    },
                    None,
                ))
            }
            SqliteSource::Import(rel_path) => {
                let resolved = resolve_import_path(&self.import_dir, &rel_path)?;
                let ensured = match project_dir {
                    Some(_) => None,
                    None => Some(
                        self.files
                            .ensure_project(project_id)
                            .map_err(|failure| internal(failure.message))?,
                    ),
                };
                Ok((
                    ResolvedTarget {
                        path: resolved.path,
                        sidecars: resolved.sidecars,
                        expected_id: Some((resolved.dev, resolved.ino)),
                        uploaded_file: None,
                    },
                    ensured,
                ))
            }
        }
    }

    async fn run_job(
        &self,
        ctx: &ConnectorContext<'_>,
        project: &ProjectDir,
        job: Job,
        wall_time: Duration,
    ) -> Result<Reply, ConnectorError> {
        let dir = JobDir::create(project).map_err(|_| internal("cannot prepare the job"))?;
        match self
            .files
            .worker()
            .run(project, &dir, job, wall_time, &ctx.cancel)
            .await
        {
            Ok(Reply::SqliteError(err)) => Err(map_worker_sqlite_error(err)),
            Ok(reply) => Ok(reply),
            Err(WorkerError::Cancelled) => Err(ConnectorError::cancelled()),
            Err(WorkerError::Timeout) => Err(ConnectorError::new(
                ConnectorErrorCode::QueryTimeout,
                "the SQLite operation took too long",
            )),
            Err(WorkerError::OutOfMemory) => {
                Err(internal("the SQLite operation needed too much memory"))
            }
            Err(WorkerError::Failed(reason)) => {
                tracing::warn!(reason, "a SQLite worker job did not finish");
                Err(ConnectorError::new(
                    ConnectorErrorCode::CorruptedFile,
                    "the SQLite worker stopped unexpectedly",
                ))
            }
        }
    }
}

enum SqliteSource {
    Upload(Uuid),
    Import(String),
}

impl SqliteSource {
    fn parse(config: &Value) -> Result<Self, ConnectorError> {
        let Some(obj) = config.as_object() else {
            return Err(ConnectorError::invalid_config(
                "SQLite config must be a JSON object",
            ));
        };

        let file_id_raw = non_empty_opt(obj.get("file_id"), "file_id")?;
        let path_raw = non_empty_opt(obj.get("path"), "path")?;

        match (file_id_raw, path_raw) {
            (Some(id_str), None) => {
                let id = Uuid::parse_str(id_str).map_err(|_| {
                    ConnectorError::invalid_config("file_id must be the id of an uploaded file")
                })?;
                Ok(Self::Upload(id))
            }
            (None, Some(path)) => {
                validate_relative_path(path)?;
                Ok(Self::Import(path.to_owned()))
            }
            (Some(_), Some(_)) => Err(ConnectorError::invalid_config(
                "choose either an uploaded file_id or a /data/import path, not both",
            )),
            (None, None) => Err(ConnectorError::invalid_config(
                "either file_id or path is required",
            )),
        }
    }
}

fn non_empty_opt<'a>(
    value: Option<&'a Value>,
    name: &str,
) -> Result<Option<&'a str>, ConnectorError> {
    let Some(value) = value else {
        return Ok(None);
    };
    if value.is_null() {
        return Ok(None);
    }
    let Some(s) = value.as_str() else {
        return Err(ConnectorError::invalid_config(format!(
            "{name} must be a string"
        )));
    };
    if s.is_empty() {
        return Ok(None);
    }
    Ok(Some(s))
}

struct ResolvedTarget {
    path: PathBuf,
    sidecars: Vec<PathBuf>,
    expected_id: Option<(u64, u64)>,
    uploaded_file: Option<Uuid>,
}

fn not_found_upload() -> ConnectorError {
    ConnectorError::invalid_config("the uploaded SQLite file does not exist")
}

fn internal(message: impl Into<String>) -> ConnectorError {
    ConnectorError::new(ConnectorErrorCode::Internal, message)
}

fn wal_warning() -> SourceWarning {
    SourceWarning {
        code: WarningCode::Custom("sqlite_wal_without_sidecars".to_owned()),
        severity: WarningSeverity::Warning,
        message_key: "connectors.sqlite.warnings.wal_without_sidecars".to_owned(),
        details: None,
    }
}

fn map_worker_sqlite_error(err: SqliteError) -> ConnectorError {
    let (code, hint) = match err.kind {
        SqliteErrorKind::NotSqlite => (
            ConnectorErrorCode::CorruptedFile,
            Some("connectors.sqlite.errors.not_sqlite"),
        ),
        SqliteErrorKind::Encrypted => (
            ConnectorErrorCode::Unsupported,
            Some("connectors.sqlite.errors.encrypted"),
        ),
        SqliteErrorKind::Truncated => (
            ConnectorErrorCode::CorruptedFile,
            Some("connectors.sqlite.errors.truncated"),
        ),
        SqliteErrorKind::Damaged => (
            ConnectorErrorCode::CorruptedFile,
            Some("connectors.sqlite.errors.damaged"),
        ),
        SqliteErrorKind::WalMissingSidecar => (
            ConnectorErrorCode::CorruptedFile,
            Some("connectors.sqlite.errors.wal_missing_sidecar"),
        ),
        SqliteErrorKind::Busy => (
            ConnectorErrorCode::Internal,
            Some("connectors.sqlite.errors.busy"),
        ),
        SqliteErrorKind::TableNotFound => (ConnectorErrorCode::TableNotFound, None),
        SqliteErrorKind::InvalidConfig => (ConnectorErrorCode::InvalidConfig, None),
        SqliteErrorKind::SortNotAllowed => {
            (ConnectorErrorCode::InvalidConfig, Some(SORT_NOT_ALLOWED))
        }
        SqliteErrorKind::SyntaxError => (ConnectorErrorCode::SyntaxError, None),
        SqliteErrorKind::ReadOnlyViolation => (ConnectorErrorCode::ReadOnlyViolation, None),
        SqliteErrorKind::Timeout => (ConnectorErrorCode::QueryTimeout, None),
        SqliteErrorKind::OutOfMemory => (ConnectorErrorCode::Internal, None),
        SqliteErrorKind::TooLarge => (ConnectorErrorCode::CatalogTooLarge, None),
        SqliteErrorKind::RowTooLarge => (ConnectorErrorCode::RowTooLarge, None),
        SqliteErrorKind::ValueError => (ConnectorErrorCode::ValueError, None),
        SqliteErrorKind::PathNotAllowed => (ConnectorErrorCode::PathNotAllowed, None),
    };
    let mut out = ConnectorError::new(code, err.message);
    if let Some(pos) = err.position {
        out = out.with_position(pos);
    }
    if let Some(hint_key) = hint {
        out = out.with_hint(hint_key);
    }
    out
}

fn param_to_worker(param: &QueryParam) -> Param {
    match param {
        QueryParam::Null => Param::Null,
        QueryParam::Boolean(b) => Param::Boolean(*b),
        QueryParam::Int64(n) => Param::Int64(*n),
        QueryParam::Float64(f) => Param::Float64(*f),
        QueryParam::Decimal(s) => Param::Decimal(s.clone()),
        QueryParam::Text(s) => Param::Text(s.clone()),
        QueryParam::Date(d) => Param::Date(*d),
        QueryParam::Timestamp(s) => Param::Timestamp(s.clone()),
        QueryParam::Bytes(b) => Param::Bytes(b.clone()),
    }
}

fn timeout_ms(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis())
        .unwrap_or(u64::MAX)
        .max(1)
}

impl Connector for SqliteConnector {
    fn descriptor(&self) -> ConnectorDescriptor {
        ConnectorDescriptor {
            kind: "sqlite".to_owned(),
            display_name_key: "connectors.sqlite.name".to_owned(),
            description_key: "connectors.sqlite.description".to_owned(),
            category: ConnectorCategory::Database,
            dialect: Some(SqlDialect::Sqlite),
            hierarchy: CatalogHierarchy::TableOnly,
            supports_preview: true,
            supports_query: true,
            fields: vec![
                FieldSpec {
                    key: "file_id".to_owned(),
                    label_key: "connectors.fields.file_id".to_owned(),
                    help_key: Some("connectors.sqlite.fields.file_id_help".to_owned()),
                    placeholder: None,
                    kind: FieldKind::FilePath,
                    group: FieldGroup::Connection,
                    required: false,
                    secret: false,
                    destination: false,
                    default_value: None,
                    validation: None,
                    options: Vec::new(),
                },
                FieldSpec {
                    key: "path".to_owned(),
                    label_key: "connectors.sqlite.fields.path".to_owned(),
                    help_key: Some("connectors.sqlite.fields.path_help".to_owned()),
                    placeholder: Some("analytics.sqlite".to_owned()),
                    kind: FieldKind::Text,
                    group: FieldGroup::Connection,
                    required: false,
                    secret: false,
                    destination: false,
                    default_value: None,
                    validation: Some(FieldValidation {
                        min: None,
                        max: None,
                        max_length: Some(1024),
                        pattern: None,
                    }),
                    options: Vec::new(),
                },
            ],
            presets: Vec::new(),
            connection_url: None,
            file_input: Some(FileInputSpec {
                extensions: vec!["sqlite".to_owned(), "sqlite3".to_owned(), "db".to_owned()],
                tables: false,
                import_field: Some("path".to_owned()),
            }),
            oauth: None,
            read_only_sql: None,
        }
    }

    fn validate_config(&self, config: &Value) -> Result<(), ConnectorError> {
        SqliteSource::parse(config).map(|_| ())
    }

    fn static_warnings(&self, _config: &Value) -> Vec<SourceWarning> {
        Vec::new()
    }

    fn check_project(
        &self,
        config: &Value,
        project: Option<&ProjectDir>,
        source_id: Option<Uuid>,
    ) -> Result<(), ConnectorError> {
        let source = SqliteSource::parse(config)?;
        match source {
            SqliteSource::Upload(file_id) => {
                let project = project.ok_or_else(not_found_upload)?;
                let state = store::load(project, file_id)
                    .map_err(|_| internal("cannot read the state of the uploaded file"))?
                    .filter(|state| {
                        state.format == FileFormat::Sqlite && state.status == FileStatus::Uploaded
                    })
                    .ok_or_else(not_found_upload)?;
                if let Some(source_id) = source_id {
                    self.files
                        .hold(project, state.file_id, source_id)
                        .map_err(|failure| internal(failure.message))?;
                }
                Ok(())
            }
            SqliteSource::Import(rel_path) => {
                let _ = resolve_import_path(&self.import_dir, &rel_path)?;
                Ok(())
            }
        }
    }

    fn test_connection<'a>(
        &'a self,
        ctx: &'a ConnectorContext<'a>,
    ) -> BoxFuture<'a, Result<TestSourceAnswer, ConnectorError>> {
        Box::pin(async move {
            let started = Instant::now();
            let (target, ensured) =
                self.resolve_target(ctx.config, ctx.project_dir, ctx.project_id)?;
            let project = ctx
                .project_dir
                .or(ensured.as_ref())
                .ok_or_else(|| internal("project directory is unavailable"))?;

            let job = Job::SqliteTest {
                path: target.path,
                sidecars: target.sidecars,
                expected_id: target.expected_id,
                timeout_ms: timeout_ms(TEST_TIMEOUT),
            };
            let Reply::SqliteTest(info) = self.run_job(ctx, project, job, TEST_TIMEOUT).await?
            else {
                return Err(internal("unexpected reply from SQLite worker"));
            };

            let mut warnings = Vec::new();
            if info.wal_without_sidecars {
                warnings.push(wal_warning());
            }

            Ok(TestSourceAnswer {
                ok: true,
                server_version: Some(info.sqlite_version),
                latency_ms: Some(u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)),
                warnings,
                error: None,
            })
        })
    }

    fn discover<'a>(
        &'a self,
        ctx: &'a ConnectorContext<'a>,
        sink: &'a mut dyn DiscoverSink,
    ) -> BoxFuture<'a, Result<DiscoverSummary, ConnectorError>> {
        Box::pin(async move {
            let (target, ensured) =
                self.resolve_target(ctx.config, ctx.project_dir, ctx.project_id)?;
            let project = ctx
                .project_dir
                .or(ensured.as_ref())
                .ok_or_else(|| internal("project directory is unavailable"))?;

            if let (Some(file_id), Some(source_id)) = (target.uploaded_file, ctx.source_id) {
                self.files
                    .claim(project, file_id, source_id)
                    .map_err(|failure| internal(failure.message))?;
            }

            let job = Job::SqliteDiscover {
                path: target.path,
                sidecars: target.sidecars,
                expected_id: target.expected_id,
                timeout_ms: timeout_ms(DISCOVER_TIMEOUT),
            };
            let Reply::SqliteDiscovered(discovery) =
                self.run_job(ctx, project, job, DISCOVER_TIMEOUT).await?
            else {
                return Err(internal("unexpected reply from SQLite worker"));
            };

            let table_count = discovery.tables.len() as u64;
            let mut column_count = 0u64;
            for table in discovery.tables {
                if ctx.cancel.is_cancelled() {
                    return Err(ConnectorError::cancelled());
                }
                column_count += table.columns.len() as u64;
                sink.push_table(table).await?;
            }

            let mut warnings = discovery.warnings;
            if discovery.wal_without_sidecars {
                warnings.push(wal_warning());
            }

            Ok(DiscoverSummary {
                schema_count: 1,
                table_count,
                column_count,
                warnings,
            })
        })
    }

    fn preview_page<'a>(
        &'a self,
        ctx: &'a ConnectorContext<'a>,
        req: &'a PreviewRequest,
    ) -> BoxFuture<'a, Result<PreviewPage, ConnectorError>> {
        self.page(ctx, req, false)
    }

    fn browse_page<'a>(
        &'a self,
        ctx: &'a ConnectorContext<'a>,
        req: &'a PreviewRequest,
    ) -> BoxFuture<'a, Result<PreviewPage, ConnectorError>> {
        self.page(ctx, req, true)
    }

    fn uses_worker(&self) -> bool {
        true
    }

    fn query<'a>(
        &'a self,
        ctx: &'a ConnectorContext<'a>,
        req: &'a QueryRequest,
        sink: &'a mut dyn ResultSink,
    ) -> BoxFuture<'a, Result<(), ConnectorError>> {
        Box::pin(async move {
            let resolved = req.resolve_for_dialect(Dialect::Sqlite)?;

            let (target, ensured) =
                self.resolve_target(ctx.config, ctx.project_dir, ctx.project_id)?;
            let project = ctx
                .project_dir
                .or(ensured.as_ref())
                .ok_or_else(|| internal("project directory is unavailable"))?;

            let timeout = req.clamped_timeout();
            let job = Job::SqliteQuery {
                path: target.path,
                sidecars: target.sidecars,
                expected_id: target.expected_id,
                sql: resolved.sql().to_owned(),
                params: req.params.iter().map(param_to_worker).collect(),
                timeout_ms: timeout_ms(timeout),
            };
            let mut told = Told::default();
            self.run_stream_job(ctx, project, job, timeout, sink, &mut told)
                .await
                .map_err(|err| resolved.map_error(err))
        })
    }
}

impl SqliteConnector {
    fn page<'a>(
        &'a self,
        ctx: &'a ConnectorContext<'a>,
        req: &'a PreviewRequest,
        by_index: bool,
    ) -> BoxFuture<'a, Result<PreviewPage, ConnectorError>> {
        Box::pin(async move {
            if !req.table.database_name.is_empty() || !req.table.schema_name.is_empty() {
                return Err(ConnectorError::new(
                    ConnectorErrorCode::TableNotFound,
                    "requested table was not found",
                ));
            }
            let (offset, after) = match &req.cursor {
                None => (0, None),
                Some(PageCursor::Offset(offset)) if *offset <= MAX_PREVIEW_OFFSET => {
                    (*offset, None)
                }
                Some(PageCursor::Keyset(token)) => (0, Some(token.clone())),
                Some(_) => return Err(ConnectorError::invalid_config("invalid page cursor")),
            };
            let page_size = req.clamped_page_size();

            let (target, ensured) =
                self.resolve_target(ctx.config, ctx.project_dir, ctx.project_id)?;
            let project = ctx
                .project_dir
                .or(ensured.as_ref())
                .ok_or_else(|| internal("project directory is unavailable"))?;

            let sort = req
                .sort
                .iter()
                .map(|s| (s.column.clone(), s.direction == SortDirection::Desc))
                .collect();

            let job = Job::SqlitePage {
                path: target.path,
                sidecars: target.sidecars,
                expected_id: target.expected_id,
                table: req.table.name.clone(),
                offset,
                limit: page_size.saturating_add(1),
                by_index,
                sort,
                after,
                timeout_ms: timeout_ms(PAGE_TIMEOUT),
            };
            let mut sink = CollectSink::for_preview(page_size);
            let mut told = Told::default();
            let mut stopped_by_oversized_next = false;
            match self
                .run_stream_job(ctx, project, job, PAGE_TIMEOUT, &mut sink, &mut told)
                .await
            {
                Ok(()) => {}
                Err(err)
                    if err.code == ConnectorErrorCode::RowTooLarge && !sink.rows.is_empty() =>
                {
                    stopped_by_oversized_next = true;
                }
                Err(err) => return Err(err),
            }

            let next_offset = offset + sink.rows.len() as u64;
            let has_more = sink.cut().is_some() || stopped_by_oversized_next;
            let columns = sink
                .columns
                .into_iter()
                .map(|col| ResultColumn {
                    name: col.name,
                    data_type: col.data_type,
                    canonical_type: col.canonical_type,
                })
                .collect();
            let next_cursor = match told.marker {
                Some(marker) => has_more.then_some(PageCursor::Keyset(marker)),
                None => (has_more && next_offset <= MAX_PREVIEW_OFFSET)
                    .then_some(PageCursor::Offset(next_offset)),
            };

            Ok(PreviewPage {
                columns,
                rows: sink.rows,
                next_cursor,
                total_rows_estimate: told.row_estimate,
            })
        })
    }

    async fn run_stream_job(
        &self,
        ctx: &ConnectorContext<'_>,
        project: &ProjectDir,
        job: Job,
        timeout: Duration,
        sink: &mut dyn ResultSink,
        told: &mut Told,
    ) -> Result<(), ConnectorError> {
        let dir = JobDir::create(project).map_err(|_| internal("cannot prepare the job"))?;
        let mut handler = SqliteStreamHandler {
            column_count: 0,
            next_marker: None,
            told,
            sink,
        };
        match self
            .files
            .worker()
            .run_stream(project, &dir, job, timeout, &ctx.cancel, &mut handler)
            .await
        {
            Ok(()) => Ok(()),
            Err(StreamFailure::Sink(err)) => Err(err),
            Err(StreamFailure::RowTooLarge) => Err(ConnectorError::new(
                ConnectorErrorCode::RowTooLarge,
                "a single row exceeds the maximum byte limit",
            )),
            Err(StreamFailure::SqliteError(err)) => Err(map_worker_sqlite_error(err)),
            Err(StreamFailure::Worker(WorkerError::Cancelled)) => Err(ConnectorError::cancelled()),
            Err(StreamFailure::Worker(WorkerError::Timeout)) => Err(ConnectorError::new(
                ConnectorErrorCode::QueryTimeout,
                "the SQLite operation took too long",
            )),
            Err(StreamFailure::Worker(WorkerError::OutOfMemory)) => {
                Err(internal("the SQLite operation needed too much memory"))
            }
            Err(StreamFailure::Worker(WorkerError::Failed(reason))) => {
                tracing::warn!(reason, "a SQLite worker query did not finish");
                Err(ConnectorError::new(
                    ConnectorErrorCode::CorruptedFile,
                    "the SQLite worker stopped unexpectedly",
                ))
            }
            Err(StreamFailure::QueryError { .. }) | Err(StreamFailure::FileError(_)) => Err(
                ConnectorError::new(ConnectorErrorCode::Internal, "unexpected worker reply"),
            ),
        }
    }
}

/// What the worker tells about a page besides its rows.
#[derive(Default)]
struct Told {
    row_estimate: Option<u64>,
    /// The marker of the last row that the sink took.
    marker: Option<String>,
}

struct SqliteStreamHandler<'a> {
    column_count: usize,
    /// The marker of the row that comes next.
    next_marker: Option<String>,
    told: &'a mut Told,
    sink: &'a mut dyn ResultSink,
}

impl StreamHandler for SqliteStreamHandler<'_> {
    fn on_row_estimate(&mut self, estimate: Option<u64>) {
        self.told.row_estimate = estimate;
    }

    fn on_marker(&mut self, marker: String) {
        self.next_marker = Some(marker);
    }

    fn on_columns<'a>(
        &'a mut self,
        columns: Vec<ColumnInfo>,
    ) -> BoxFuture<'a, Result<(), ConnectorError>> {
        Box::pin(async move {
            let query_cols: Vec<QueryColumn> = columns
                .into_iter()
                .map(|col| QueryColumn {
                    name: col.name,
                    data_type: col.data_type,
                    canonical_type: col.canonical_type,
                    precision: None,
                    scale: None,
                })
                .collect();
            self.column_count = query_cols.len();
            self.sink.columns(query_cols).await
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
            validate_json_row_line(line, self.column_count)
                .map_err(|_| internal("malformed row from SQLite worker"))?;
            let flow = self.sink.row_json(line).await?;
            if flow == Flow::More
                && let Some(marker) = self.next_marker.take()
            {
                self.told.marker = Some(marker);
            }
            Ok(flow)
        })
    }

    fn on_row_exceeded_cap<'a>(&'a mut self) -> BoxFuture<'a, Result<Flow, ConnectorError>> {
        Box::pin(async move { self.sink.row_exceeded_cap().await })
    }
}
