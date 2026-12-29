//! Sources made from an uploaded file. `csv`, `excel` and `parquet` differ only in the files that
//! they take. Every read of the data happens in the worker.

use std::{sync::Arc, time::Instant};

use data2dash_protocol::{
    files::{FileErrorCode, FileFormat},
    sources::{
        CanonicalType, CatalogHierarchy, ConnectorCategory, ConnectorDescriptor,
        ConnectorErrorCode, DiscoverSummary, DiscoveredColumn, DiscoveredTable, FieldGroup,
        FieldKind, FieldSpec, FileInputSpec, SourceWarning, SqlDialect, TableKind,
        TestSourceAnswer,
    },
    worker::{Cut, ImportedTable, Job, Param, Reply, Rows, TableFile},
};
use data2dash_sqlguard::Dialect;
use futures_util::future::BoxFuture;
use serde_json::Value;
use tokio::sync::mpsc;
use uuid::Uuid;

use super::{
    CellValue, Connector, ConnectorContext, ConnectorError, DiscoverSink, MAX_PREVIEW_OFFSET,
    PageCursor, PreviewPage, PreviewRequest, QueryChunk, QueryParam, QueryRequest, QuerySummary,
    ResultColumn, SortDirection, TableRef, TruncationReason,
};
use crate::{
    files::{Files, store},
    projects::ProjectDir,
    worker::{JobDir, WorkerError},
};

const PAGE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
const CHUNK_ROWS: usize = 500;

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

    async fn run(
        &self,
        ctx: &ConnectorContext<'_>,
        project: &ProjectDir,
        job: Job,
        wall_time: std::time::Duration,
    ) -> Result<Rows, ConnectorError> {
        let dir = JobDir::create(project).map_err(|_| internal("cannot prepare the job"))?;
        let reply = self
            .files
            .worker()
            .run(project, &dir, job, wall_time, &ctx.cancel)
            .await;
        match reply {
            Ok(Reply::Rows(rows)) => Ok(rows),
            Ok(Reply::Query(message)) => Err(ConnectorError::new(
                ConnectorErrorCode::SyntaxError,
                message,
            )),
            Ok(Reply::File(error)) if error.code == FileErrorCode::WorkerOutOfMemory => {
                Err(internal("the query needs too much memory"))
            }
            Ok(_) => Err(ConnectorError::new(
                ConnectorErrorCode::CorruptedFile,
                "the imported data cannot be read",
            )),
            Err(WorkerError::Cancelled) => Err(ConnectorError::cancelled()),
            Err(WorkerError::Timeout) => Err(ConnectorError::new(
                ConnectorErrorCode::QueryTimeout,
                "the query took too long",
            )),
            Err(WorkerError::OutOfMemory) => Err(internal("the query needs too much memory")),
            Err(WorkerError::Failed(reason)) => {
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

fn columns(rows: &Rows) -> Vec<ResultColumn> {
    rows.columns
        .iter()
        .map(|column| ResultColumn {
            name: column.name.clone(),
            data_type: column.data_type.clone(),
            canonical_type: column.canonical_type,
        })
        .collect()
}

/// The worker answers with text. A value that does not parse stays text.
fn cell(canonical_type: CanonicalType, text: Option<String>) -> CellValue {
    let Some(text) = text else {
        return CellValue::Null;
    };
    match canonical_type {
        CanonicalType::Boolean => text.parse().map(CellValue::Boolean).ok(),
        CanonicalType::Int64 => text.parse().map(CellValue::Int64).ok(),
        CanonicalType::Uint64 => text.parse().map(CellValue::Uint64).ok(),
        CanonicalType::Float64 => text.parse().map(CellValue::Float64).ok(),
        CanonicalType::Decimal => return CellValue::Decimal(text),
        CanonicalType::Date => return CellValue::Date(text),
        CanonicalType::Time => return CellValue::Time(text),
        CanonicalType::Timestamp => return CellValue::Timestamp(text),
        CanonicalType::TimestampTz => return CellValue::TimestampTz(text),
        _ => None,
    }
    .unwrap_or(CellValue::Text(text))
}

fn cells(columns: &[ResultColumn], rows: Vec<Vec<Option<String>>>) -> Vec<Vec<CellValue>> {
    rows.into_iter()
        .map(|row| {
            row.into_iter()
                .zip(columns)
                .map(|(value, column)| cell(column.canonical_type, value))
                .collect()
        })
        .collect()
}

/// The worker writes bytes as hex. A page shows them like the bytes of every other source.
fn binary_from_hex(columns: &[ResultColumn], rows: &mut [Vec<CellValue>]) {
    for row in rows {
        for (cell, column) in row.iter_mut().zip(columns) {
            if column.canonical_type == CanonicalType::Binary
                && let CellValue::Text(hex) = cell
                && let Some(bytes) = from_hex(hex)
            {
                *cell = CellValue::Bytes(bytes);
            }
        }
    }
}

fn from_hex(hex: &str) -> Option<Vec<u8>> {
    let (pairs, rest) = hex.as_bytes().as_chunks::<2>();
    if !rest.is_empty() {
        return None;
    }
    pairs
        .iter()
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok())
        .collect()
}

fn param(param: &QueryParam) -> Param {
    match param {
        QueryParam::Null => Param::Null,
        QueryParam::Boolean(value) => Param::Boolean(*value),
        QueryParam::Int64(value) => Param::Int64(*value),
        QueryParam::Float64(value) => Param::Float64(*value),
        QueryParam::Text(value) => Param::Text(value.clone()),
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
                limit: page_size,
                sort,
            };
            let rows = self.run(ctx, ready.project, job, PAGE_TIMEOUT).await?;
            let next = offset + rows.rows.len() as u64;
            let more = next < table.row_count && !rows.rows.is_empty();
            let columns = columns(&rows);
            let mut page_cells = cells(&columns, rows.rows);
            binary_from_hex(&columns, &mut page_cells);
            Ok(PreviewPage {
                rows: page_cells,
                columns,
                next_cursor: (more && next <= MAX_PREVIEW_OFFSET)
                    .then_some(PageCursor::Offset(next)),
                total_rows_estimate: Some(table.row_count),
            })
        })
    }

    fn query<'a>(
        &'a self,
        ctx: &'a ConnectorContext<'a>,
        req: &'a QueryRequest,
        tx: mpsc::Sender<QueryChunk>,
    ) -> BoxFuture<'a, Result<QuerySummary, ConnectorError>> {
        Box::pin(async move {
            let started = Instant::now();
            let sql = data2dash_sqlguard::check(&req.sql, Dialect::DuckDb).map_err(|error| {
                ConnectorError::read_only_violation("only queries that read are allowed")
                    .with_hint(error.message_key)
            })?;
            let ready = self.open(ctx.config, ctx.project_dir)?;
            let job = Job::Query {
                tables: ready.files,
                sql: sql.sql().to_owned(),
                params: req.params.iter().map(param).collect(),
                max_rows: req.limits.max_rows,
                max_bytes: req.limits.max_bytes,
            };
            let rows = self
                .run(ctx, ready.project, job, req.limits.clamped_timeout())
                .await?;
            let columns = columns(&rows);
            let summary = QuerySummary {
                row_count: rows.rows.len() as u64,
                bytes_sent: rows.bytes,
                elapsed_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
                truncated: rows.cut.map(|cut| match cut {
                    Cut::Rows => TruncationReason::RowLimit,
                    Cut::Bytes => TruncationReason::ByteLimit,
                }),
            };
            let mut cells = cells(&columns, rows.rows);
            let mut first = Some(columns);
            // The first chunk carries the columns, also when there is no row.
            while first.is_some() || !cells.is_empty() {
                let rest = cells.split_off(cells.len().min(CHUNK_ROWS));
                let chunk = QueryChunk {
                    columns: first.take(),
                    rows: std::mem::replace(&mut cells, rest),
                };
                tx.send(chunk)
                    .await
                    .map_err(|_| ConnectorError::cancelled())?;
            }
            Ok(summary)
        })
    }
}
