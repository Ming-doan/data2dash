//! Sources made from an uploaded file. `csv`, `excel` and `parquet` differ only in the files that
//! they take. Every read of the data happens in the worker.

use std::sync::Arc;

use data2dash_protocol::{
    files::{FileErrorCode, FileFormat},
    sources::{
        CatalogHierarchy, ConnectorCategory, ConnectorDescriptor, ConnectorErrorCode,
        DiscoverSummary, DiscoveredColumn, DiscoveredTable, FieldGroup, FieldKind, FieldSpec,
        FileInputSpec, SourceWarning, SqlDialect, TableKind, TestSourceAnswer,
    },
    worker::{ColumnInfo, ImportedTable, Job, Param, QueryErrorKind, TableFile},
};
use data2dash_sqlguard::Dialect;
use futures_util::future::BoxFuture;
use serde_json::Value;
use uuid::Uuid;

use super::{
    CollectSink, Connector, ConnectorContext, ConnectorError, DiscoverSink, Flow,
    MAX_PREVIEW_OFFSET, PageCursor, PreviewPage, PreviewRequest, QueryColumn, QueryParam,
    QueryRequest, ResultColumn, ResultSink, SortDirection, TableRef, sort_not_allowed,
    validate_json_row_line,
};
use crate::{
    files::{Files, store},
    projects::ProjectDir,
    worker::{JobDir, StreamFailure, StreamHandler, WorkerError},
};

const PAGE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

#[derive(Clone, Copy)]
pub enum FileKind {
    Csv,
    Excel,
    Parquet,
}

impl FileKind {
    const ALL: [Self; 3] = [Self::Csv, Self::Excel, Self::Parquet];

    const fn name(self) -> &'static str {
        match self {
            Self::Csv => "csv",
            Self::Excel => "excel",
            Self::Parquet => "parquet",
        }
    }

    fn extensions(self) -> Vec<String> {
        let extensions: &[&str] = match self {
            Self::Csv => &["csv", "tsv"],
            Self::Excel => &["xlsx"],
            Self::Parquet => &["parquet"],
        };
        extensions.iter().map(|&ending| ending.to_owned()).collect()
    }

    const fn takes(self, format: FileFormat) -> bool {
        matches!(
            (self, format),
            (Self::Csv, FileFormat::Csv | FileFormat::Tsv)
                | (Self::Excel, FileFormat::Excel)
                | (Self::Parquet, FileFormat::Parquet)
        )
    }
}

pub struct FileConnector {
    kind: FileKind,
    files: Arc<Files>,
}

/// One connector for each kind of file.
pub fn connectors(files: &Arc<Files>) -> impl Iterator<Item = Arc<dyn Connector>> {
    FileKind::ALL.into_iter().map(|kind| {
        Arc::new(FileConnector {
            kind,
            files: Arc::clone(files),
        }) as Arc<dyn Connector>
    })
}

/// A file that was imported.
struct Ready<'a> {
    project: &'a ProjectDir,
    file_id: Uuid,
    tables: Vec<ImportedTable>,
    files: Vec<TableFile>,
}

fn file_id(config: &Value) -> Result<Uuid, ConnectorError> {
    config
        .get("file_id")
        .and_then(Value::as_str)
        .and_then(|id| Uuid::parse_str(id).ok())
        .ok_or_else(|| ConnectorError::invalid_config("file_id must be the id of an uploaded file"))
}

fn not_found() -> ConnectorError {
    ConnectorError::invalid_config("the file does not exist or is not imported")
}

fn internal(message: impl Into<String>) -> ConnectorError {
    ConnectorError::new(ConnectorErrorCode::Internal, message)
}

impl FileConnector {
    fn open<'a>(
        &self,
        config: &Value,
        project: Option<&'a ProjectDir>,
    ) -> Result<Ready<'a>, ConnectorError> {
        let file_id = file_id(config)?;
        let project = project.ok_or_else(not_found)?;
        let state = store::load(project, file_id)
            .map_err(|_| internal("cannot read the state of the file"))?
            .filter(|state| self.kind.takes(state.format) && !state.tables.is_empty())
            .ok_or_else(not_found)?;
        Ok(Ready {
            project,
            file_id,
            files: store::table_files(project, &state),
            tables: state.tables,
        })
    }

    /// `short` reads only the start of a long value.
    fn page<'a>(
        &'a self,
        ctx: &'a ConnectorContext<'a>,
        req: &'a PreviewRequest,
        short: bool,
    ) -> BoxFuture<'a, Result<PreviewPage, ConnectorError>> {
        Box::pin(async move {
            let ready = self.open(ctx.config, ctx.project_dir)?;
            let index = table_index(&ready.tables, &req.table)?;
            let table = &ready.tables[index];
            let offset = match &req.cursor {
                None => 0,
                Some(PageCursor::Offset(offset)) if *offset <= MAX_PREVIEW_OFFSET => *offset,
                Some(_) => return Err(ConnectorError::invalid_config("invalid page cursor")),
            };
            let mut sort = Vec::with_capacity(req.sort.len());
            for spec in &req.sort {
                if !table
                    .columns
                    .iter()
                    .any(|column| column.name == spec.column)
                {
                    return Err(ConnectorError::invalid_config("unknown sort column"));
                }
                sort.push((spec.column.clone(), spec.direction == SortDirection::Desc));
            }
            let page_size = req.clamped_page_size();
            let job = Job::Page {
                table: ready.files[index].clone(),
                offset,
                limit: page_size.saturating_add(1),
                sort,
                short,
            };
            let mut sink = CollectSink::for_preview(page_size);
            let mut stopped_by_oversized_next = false;
            match self
                .run_stream_job(ctx, ready.project, job, PAGE_TIMEOUT, &mut sink)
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
            let next = offset + sink.rows.len() as u64;
            let more = sink.cut().is_some() || stopped_by_oversized_next;
            let columns = sink
                .columns
                .into_iter()
                .map(|col| ResultColumn {
                    name: col.name,
                    data_type: col.data_type,
                    canonical_type: col.canonical_type,
                })
                .collect();
            Ok(PreviewPage {
                columns,
                rows: sink.rows,
                next_cursor: (more && next <= MAX_PREVIEW_OFFSET)
                    .then_some(PageCursor::Offset(next)),
                total_rows_estimate: Some(table.row_count),
            })
        })
    }

    async fn run_stream_job(
        &self,
        ctx: &ConnectorContext<'_>,
        project: &ProjectDir,
        job: Job,
        wall_time: std::time::Duration,
        sink: &mut dyn ResultSink,
    ) -> Result<(), ConnectorError> {
        let dir = JobDir::create(project).map_err(|_| internal("cannot prepare the job"))?;
        let mut handler = FileStreamHandler {
            column_count: 0,
            sink,
        };
        let res = self
            .files
            .worker()
            .run_stream(project, &dir, job, wall_time, &ctx.cancel, &mut handler)
            .await;
        match res {
            Ok(()) => Ok(()),
            Err(StreamFailure::Sink(err)) => Err(err),
            Err(StreamFailure::RowTooLarge)
            | Err(StreamFailure::QueryError {
                kind: QueryErrorKind::RowTooLarge,
                ..
            }) => Err(ConnectorError::new(
                ConnectorErrorCode::RowTooLarge,
                "a single row exceeds the maximum byte limit",
            )),
            Err(StreamFailure::QueryError {
                kind: QueryErrorKind::Value,
                message,
                position,
            }) => {
                let mut err = ConnectorError::new(ConnectorErrorCode::ValueError, message);
                if let Some(pos) = position {
                    err = err.with_position(pos);
                }
                Err(err)
            }
            Err(StreamFailure::QueryError {
                kind: QueryErrorKind::Unsupported,
                message,
                position,
            }) => {
                let mut err = ConnectorError::new(ConnectorErrorCode::Unsupported, message);
                if let Some(pos) = position {
                    err = err.with_position(pos);
                }
                Err(err)
            }
            Err(StreamFailure::QueryError {
                kind: QueryErrorKind::Syntax,
                message,
                position,
            }) => {
                let mut err = ConnectorError::new(ConnectorErrorCode::SyntaxError, message);
                if let Some(pos) = position {
                    err = err.with_position(pos);
                }
                Err(err)
            }
            Err(StreamFailure::FileError(error))
                if error.code == FileErrorCode::WorkerOutOfMemory =>
            {
                Err(internal("the query needs too much memory"))
            }
            Err(StreamFailure::FileError(_)) | Err(StreamFailure::SqliteError(_)) => {
                Err(ConnectorError::new(
                    ConnectorErrorCode::CorruptedFile,
                    "the imported data cannot be read",
                ))
            }
            Err(StreamFailure::Worker(WorkerError::Cancelled)) => Err(ConnectorError::cancelled()),
            Err(StreamFailure::Worker(WorkerError::Timeout)) => Err(ConnectorError::new(
                ConnectorErrorCode::QueryTimeout,
                "the query took too long",
            )),
            Err(StreamFailure::Worker(WorkerError::OutOfMemory)) => {
                Err(internal("the query needs too much memory"))
            }
            Err(StreamFailure::Worker(WorkerError::Failed(reason))) => {
                tracing::warn!(reason, "a query of a file did not finish");
                Err(internal("the query failed"))
            }
        }
    }
}

fn discovered(kind: FileKind, table: &ImportedTable) -> DiscoveredTable {
    DiscoveredTable {
        database_name: String::new(),
        schema_name: String::new(),
        name: table.name.clone(),
        kind: match kind {
            FileKind::Excel => TableKind::Sheet,
            FileKind::Csv | FileKind::Parquet => TableKind::File,
        },
        row_estimate: i64::try_from(table.row_count).ok(),
        comment: None,
        columns: table
            .columns
            .iter()
            .zip(1..)
            .map(|(column, ordinal_position)| DiscoveredColumn {
                name: column.name.clone(),
                ordinal_position,
                data_type: column.data_type.clone(),
                canonical_type: column.canonical_type,
                nullable: true,
                is_primary_key: false,
                primary_key_position: None,
                is_indexed: false,
                comment: None,
            })
            .collect(),
        foreign_keys: Vec::new(),
    }
}

fn param(param: &QueryParam) -> Param {
    match param {
        QueryParam::Null => Param::Null,
        QueryParam::Boolean(value) => Param::Boolean(*value),
        QueryParam::Int64(value) => Param::Int64(*value),
        QueryParam::Float64(value) => Param::Float64(*value),
        QueryParam::Decimal(value) => Param::Decimal(value.clone()),
        QueryParam::Text(value) => Param::Text(value.clone()),
        QueryParam::Date(value) => Param::Date(*value),
        QueryParam::Timestamp(value) => Param::Timestamp(value.clone()),
        QueryParam::Bytes(value) => Param::Bytes(value.clone()),
    }
}

fn table_index(tables: &[ImportedTable], table: &TableRef) -> Result<usize, ConnectorError> {
    tables
        .iter()
        .position(|candidate| {
            table.database_name.is_empty()
                && table.schema_name.is_empty()
                && candidate.name == table.name
        })
        .ok_or_else(|| {
            ConnectorError::new(
                ConnectorErrorCode::TableNotFound,
                "the table does not exist",
            )
        })
}

impl Connector for FileConnector {
    fn descriptor(&self) -> ConnectorDescriptor {
        let kind = self.kind.name();
        ConnectorDescriptor {
            kind: kind.to_owned(),
            display_name_key: format!("connectors.{kind}.name"),
            description_key: format!("connectors.{kind}.description"),
            category: ConnectorCategory::File,
            dialect: Some(SqlDialect::DuckDb),
            hierarchy: CatalogHierarchy::TableOnly,
            supports_preview: true,
            supports_query: true,
            fields: vec![FieldSpec {
                key: "file_id".to_owned(),
                label_key: "connectors.fields.file_id".to_owned(),
                help_key: None,
                placeholder: None,
                kind: FieldKind::FilePath,
                group: FieldGroup::Connection,
                required: true,
                secret: false,
                // There is no secret whose way it could decide.
                destination: false,
                default_value: None,
                validation: None,
                options: Vec::new(),
            }],
            presets: Vec::new(),
            connection_url: None,
            file_input: Some(FileInputSpec {
                extensions: self.kind.extensions(),
                tables: true,
                import_field: None,
            }),
            oauth: None,
            read_only_sql: None,
        }
    }

    fn validate_config(&self, config: &Value) -> Result<(), ConnectorError> {
        file_id(config).map(|_| ())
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
        let ready = self.open(config, project)?;
        // The file must stay, also if the tables of the source are never read again.
        if let Some(source_id) = source_id {
            self.files
                .hold(ready.project, ready.file_id, source_id)
                .map_err(|failure| internal(failure.message))?;
        }
        Ok(())
    }

    fn test_connection<'a>(
        &'a self,
        ctx: &'a ConnectorContext<'a>,
    ) -> BoxFuture<'a, Result<TestSourceAnswer, ConnectorError>> {
        Box::pin(async move {
            self.open(ctx.config, ctx.project_dir)?;
            Ok(TestSourceAnswer {
                ok: true,
                server_version: None,
                latency_ms: None,
                warnings: Vec::new(),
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
            let ready = self.open(ctx.config, ctx.project_dir)?;
            if let Some(source_id) = ctx.source_id {
                self.files
                    .claim(ready.project, ready.file_id, source_id)
                    .map_err(|failure| internal(failure.message))?;
            }
            let mut column_count = 0;
            for table in &ready.tables {
                column_count += table.columns.len() as u64;
                sink.push_table(discovered(self.kind, table)).await?;
            }
            Ok(DiscoverSummary {
                schema_count: 1,
                table_count: ready.tables.len() as u64,
                column_count,
                warnings: Vec::new(),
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
        // A file has no index that gives an order.
        if !req.sort.is_empty() {
            return Box::pin(async { Err(sort_not_allowed()) });
        }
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
            let resolved = req.resolve_for_dialect(Dialect::DuckDb)?;
            let ready = self.open(ctx.config, ctx.project_dir)?;
            let job = Job::Query {
                tables: ready.files,
                sql: resolved.sql().to_owned(),
                params: req.params.iter().map(param).collect(),
            };
            self.run_stream_job(ctx, ready.project, job, req.clamped_timeout(), sink)
                .await
                .map_err(|err| resolved.map_error(err))
        })
    }
}

struct FileStreamHandler<'a> {
    column_count: usize,
    sink: &'a mut dyn ResultSink,
}

impl StreamHandler for FileStreamHandler<'_> {
    fn on_columns<'a>(
        &'a mut self,
        columns: Vec<ColumnInfo>,
    ) -> BoxFuture<'a, Result<(), ConnectorError>> {
        Box::pin(async move {
            let query_cols: Vec<QueryColumn> = columns
                .into_iter()
                .map(|column| QueryColumn {
                    name: column.name,
                    data_type: column.data_type,
                    canonical_type: column.canonical_type,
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
                .map_err(|_| internal("malformed row from file worker"))?;
            self.sink.row_json(line).await
        })
    }

    fn on_row_exceeded_cap<'a>(&'a mut self) -> BoxFuture<'a, Result<Flow, ConnectorError>> {
        Box::pin(async move { self.sink.row_exceeded_cap().await })
    }
}
