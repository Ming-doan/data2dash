//! Google Sheets connector: OAuth (`drive.file`), Google Drive change detection, and the same
//! table detection and Parquet path as Excel files inside `data2dash-worker`.

pub mod api;
pub mod store;
#[cfg(test)]
mod tests;

use std::{
    collections::HashMap,
    fs::{self, OpenOptions},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

use data2dash_protocol::{
    files::FileErrorCode,
    sources::{
        CatalogHierarchy, ConnectorCategory, ConnectorDescriptor, ConnectorErrorCode,
        DiscoverSummary, DiscoveredColumn, DiscoveredTable, FieldGroup, FieldKind, FieldSpec,
        FieldValidation, OauthSpec, SourceWarning, SqlDialect, TableKind, TestSourceAnswer,
    },
    worker::{ColumnInfo, ImportedTable, Job, Param, QueryErrorKind, Reply, SheetValuesSource},
};
use data2dash_sqlguard::Dialect;
use futures_util::future::BoxFuture;
use serde_json::Value;
use uuid::Uuid;

use self::{
    api::{
        DriveFileMeta, GoogleApiClient, GoogleApiError, NoopOAuthRefresher, OAuthRefresher,
        OAuthToken, RefreshError,
    },
    store::SheetState,
};
use super::{
    CollectSink, Connector, ConnectorContext, ConnectorError, DiscoverSink, Flow,
    MAX_PREVIEW_OFFSET, PageCursor, PreviewPage, PreviewRequest, QueryColumn, QueryParam,
    QueryRequest, ResultColumn, ResultSink, SecretMap, SortDirection, TableRef, sort_not_allowed,
    source_secrets::{SecretBinding, SourceSecrets},
    validate_json_row_line,
};
use crate::{
    files::{Files, store as file_store},
    projects::ProjectDir,
    worker::{JobDir, StreamFailure, StreamHandler, WorkerError},
};

pub const DEFAULT_REFRESH_INTERVAL_MINUTES: i64 = 60;
const MIN_REFRESH_INTERVAL_MINUTES: i64 = 1;
const MAX_REFRESH_INTERVAL_MINUTES: i64 = 10_080;
const IMPORT_TIMEOUT: Duration = Duration::from_secs(10 * 60);
const PAGE_TIMEOUT: Duration = Duration::from_secs(30);
/// Refresh access tokens shortly before expiry to avoid mid-request 401s.
const TOKEN_REFRESH_MARGIN_SECS: i64 = 60;

pub struct GoogleSheetsConnector {
    files: Arc<Files>,
    source_secrets: Option<Arc<SourceSecrets>>,
    refresher: Arc<dyn OAuthRefresher>,
    api: GoogleApiClient,
    clock: Arc<dyn Fn() -> u64 + Send + Sync>,
    sync_locks: Mutex<HashMap<Uuid, Arc<tokio::sync::Mutex<()>>>>,
}

impl GoogleSheetsConnector {
    #[must_use]
    pub fn new(
        files: Arc<Files>,
        source_secrets: Option<Arc<SourceSecrets>>,
        refresher: Arc<dyn OAuthRefresher>,
    ) -> Self {
        let api = GoogleApiClient::system().expect("system TLS roots are available");
        Self {
            files,
            source_secrets,
            refresher,
            api,
            clock: Arc::new(file_store::now),
            sync_locks: Mutex::new(HashMap::new()),
        }
    }

    #[must_use]
    pub fn without_refresh(files: Arc<Files>) -> Self {
        Self::new(files, None, Arc::new(NoopOAuthRefresher))
    }

    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn for_test(
        files: Arc<Files>,
        source_secrets: Option<Arc<SourceSecrets>>,
        refresher: Arc<dyn OAuthRefresher>,
        api: GoogleApiClient,
        clock: Arc<dyn Fn() -> u64 + Send + Sync>,
    ) -> Self {
        Self {
            files,
            source_secrets,
            refresher,
            api,
            clock,
            sync_locks: Mutex::new(HashMap::new()),
        }
    }

    fn sync_lock(&self, key: Uuid) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = self
            .sync_locks
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        Arc::clone(locks.entry(key).or_default())
    }

    fn now_secs(&self) -> u64 {
        (self.clock)()
    }

    fn parse_token(secrets: &SecretMap) -> Result<OAuthToken, ConnectorError> {
        let raw = secrets.get("oauth_token").ok_or_else(|| {
            ConnectorError::missing_secret("Google sign-in is required")
                .with_hint("connectors.google_sheets.errors.reconnect_required")
        })?;
        serde_json::from_str::<OAuthToken>(raw).map_err(|_| {
            ConnectorError::missing_secret("stored Google credentials are invalid")
                .with_hint("connectors.google_sheets.errors.reconnect_required")
        })
    }

    fn save_updated_token(
        &self,
        ctx: &ConnectorContext<'_>,
        token: &OAuthToken,
    ) -> Result<(), ConnectorError> {
        let (Some(source_id), Some(secrets)) = (ctx.source_id, &self.source_secrets) else {
            return Ok(());
        };
        let encoded = serde_json::to_string(token)
            .map_err(|_| internal("could not serialize refreshed token"))?;
        let json = serde_json::json!({ "oauth_token": encoded });
        let pairs: SecretMap = serde_json::from_value(json)
            .map_err(|_| internal("could not encode refreshed token"))?;
        let binding = SecretBinding::new(ctx.project_id, &self.descriptor(), ctx.config);
        secrets
            .put(source_id, &binding, &pairs)
            .map_err(|_| internal("could not persist refreshed Google token"))
    }

    async fn refresh_token(
        &self,
        ctx: &ConnectorContext<'_>,
        token: &mut OAuthToken,
    ) -> Result<(), ConnectorError> {
        let Some(source_id) = ctx.source_id else {
            return Err(ConnectorError::authentication_failed(
                "Google sign-in expired before saving the source",
            )
            .with_hint("connectors.google_sheets.errors.reconnect_required"));
        };
        let refresh = token.refresh_token.as_deref().ok_or_else(|| {
            ConnectorError::authentication_failed("Google sign-in expired and has no renewal token")
                .with_hint("connectors.google_sheets.errors.reconnect_required")
        })?;
        let binding = token.refresh_binding.as_deref().unwrap_or_default();
        let answer = match self
            .refresher
            .refresh(source_id, "google", refresh, binding)
            .await
        {
            Ok(answer) => answer,
            Err(RefreshError::Revoked) => {
                return Err(ConnectorError::authentication_failed(
                    "Google access was revoked or expired",
                )
                .with_hint("connectors.google_sheets.errors.reconnect_required"));
            }
            Err(RefreshError::Unavailable | RefreshError::Failed) => {
                return Err(ConnectorError::new(
                    ConnectorErrorCode::NetworkUnreachable,
                    "could not renew Google access token",
                ));
            }
        };
        token.access_token = answer.access_token;
        if let Some(new_refresh) = answer.refresh_token {
            token.refresh_token = Some(new_refresh);
        }
        if let Some(new_binding) = answer.binding {
            token.refresh_binding = Some(new_binding);
        }
        token.expires_at = answer
            .expires_in
            .map(|secs| (self.now_secs() as i64).saturating_add(secs as i64));
        self.save_updated_token(ctx, token)?;
        Ok(())
    }

    async fn ensure_valid_token(
        &self,
        ctx: &ConnectorContext<'_>,
        token: &mut OAuthToken,
    ) -> Result<(), ConnectorError> {
        let now = self.now_secs() as i64;
        if let Some(expires_at) = token.expires_at
            && now + TOKEN_REFRESH_MARGIN_SECS >= expires_at
            && token.refresh_token.is_some()
        {
            self.refresh_token(ctx, token).await?;
        }
        Ok(())
    }

    async fn with_drive_meta(
        &self,
        ctx: &ConnectorContext<'_>,
        spreadsheet_id: &str,
        token: &mut OAuthToken,
    ) -> Result<DriveFileMeta, ConnectorError> {
        self.ensure_valid_token(ctx, token).await?;
        match self
            .api
            .get_file_metadata(&token.access_token, spreadsheet_id, &ctx.cancel)
            .await
        {
            Ok(meta) => Ok(meta),
            Err(GoogleApiError::Unauthorized) => {
                self.refresh_token(ctx, token).await?;
                self.api
                    .get_file_metadata(&token.access_token, spreadsheet_id, &ctx.cancel)
                    .await
                    .map_err(map_google_error)
            }
            Err(err) => Err(map_google_error(err)),
        }
    }

    async fn ensure_synced(
        &self,
        ctx: &ConnectorContext<'_>,
        force: bool,
    ) -> Result<(ProjectDir, Uuid, SheetState), ConnectorError> {
        let spreadsheet_id = parse_spreadsheet_id(ctx.config)?;
        let interval_secs = parse_refresh_interval_minutes(ctx.config)? * 60;
        let project = match ctx.project_dir {
            Some(dir) => dir.clone(),
            None => self
                .files
                .ensure_project(ctx.project_id)
                .map_err(|failure| internal(failure.message))?,
        };
        let state_id = ctx.source_id.unwrap_or(ctx.project_id);
        let lock = self.sync_lock(state_id);
        let _guard = lock.lock().await;

        let existing = store::load(&project, state_id)
            .map_err(|_| internal("cannot read synced Google Sheet state"))?;
        let now = self.now_secs();

        if !force
            && let Some(ref state) = existing
            && state.spreadsheet_id == spreadsheet_id
            && store::all_files_present(&project, state_id, state)
            && now.saturating_sub(state.synced_at) < interval_secs
        {
            return Ok((project, state_id, state.clone()));
        }

        let mut token = Self::parse_token(ctx.secrets)?;
        let meta = self
            .with_drive_meta(ctx, &spreadsheet_id, &mut token)
            .await?;
        if !meta.is_spreadsheet() {
            return Err(
                ConnectorError::invalid_config("the selected file is not a Google Sheet")
                    .with_hint("connectors.google_sheets.errors.not_a_spreadsheet"),
            );
        }

        let unchanged = existing.as_ref().is_some_and(|state| {
            state.spreadsheet_id == spreadsheet_id
                && store::all_files_present(&project, state_id, state)
                && (meta.modified_time.is_some() || meta.version.is_some())
                && state.modified_time == meta.modified_time
                && state.drive_version == meta.version
        });

        if unchanged && let Some(mut state) = existing {
            state.synced_at = now;
            store::save(&project, state_id, &state)
                .map_err(|_| internal("cannot update synced Google Sheet state"))?;
            return Ok((project, state_id, state));
        }

        let workbook = match self
            .api
            .download_workbook(&token.access_token, &spreadsheet_id, &ctx.cancel)
            .await
        {
            Ok(book) => book,
            Err(GoogleApiError::Unauthorized) => {
                self.refresh_token(ctx, &mut token).await?;
                self.api
                    .download_workbook(&token.access_token, &spreadsheet_id, &ctx.cancel)
                    .await
                    .map_err(map_google_error)?
            }
            Err(err) => return Err(map_google_error(err)),
        };

        let dir = JobDir::create(&project).map_err(|_| internal("cannot prepare the job"))?;
        let input_path = dir.path().join("sheets.json");
        {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o640)
                .open(&input_path)
                .map_err(|_| internal("cannot write downloaded sheet values"))?;
            serde_json::to_writer(&mut file, &workbook)
                .map_err(|_| internal("cannot serialize downloaded sheet values"))?;
            file.sync_all()
                .map_err(|_| internal("cannot flush downloaded sheet values"))?;
        }

        let previous = existing
            .as_ref()
            .filter(|state| state.spreadsheet_id == spreadsheet_id)
            .map_or_else(Vec::new, |state| state.tables.clone());
        let next_version = existing.as_ref().map_or(1, |state| state.version + 1);
        let job = Job::ImportSheetValues {
            source: SheetValuesSource {
                input: input_path,
                name: meta.name,
                options: Default::default(),
                previous,
            },
            out: dir.out(),
        };
        let reply = self
            .files
            .worker()
            .run(&project, &dir, job, IMPORT_TIMEOUT, &ctx.cancel)
            .await;

        let tables = match reply {
            Ok(Reply::Imported(tables)) => tables,
            Ok(Reply::File(error)) => return Err(map_file_error(error.code)),
            Ok(_) => return Err(internal("unexpected reply from worker")),
            Err(WorkerError::Cancelled) => return Err(ConnectorError::cancelled()),
            Err(WorkerError::Timeout) => {
                return Err(ConnectorError::new(
                    ConnectorErrorCode::QueryTimeout,
                    "converting the Google Sheet took too long",
                ));
            }
            Err(WorkerError::OutOfMemory) => {
                return Err(internal(
                    "converting the Google Sheet needed too much memory",
                ));
            }
            Err(WorkerError::Failed(reason)) => {
                tracing::warn!(reason, "Google Sheet import worker failed");
                return Err(internal("could not convert the Google Sheet"));
            }
        };

        let tables_folder = store::tables_dir(&project, state_id, next_version);
        let _ = fs::remove_dir_all(&tables_folder);
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o750)
            .create(&tables_folder)
            .map_err(|_| internal("cannot create tables folder"))?;
        for table in &tables {
            dir.take_output(&table.file, &tables_folder.join(&table.file))
                .map_err(|_| internal("cannot store converted Parquet table"))?;
        }

        let state = SheetState {
            spreadsheet_id,
            modified_time: meta.modified_time,
            drive_version: meta.version,
            synced_at: now,
            tables,
            version: next_version,
        };
        store::save(&project, state_id, &state)
            .map_err(|_| internal("cannot save Google Sheet state"))?;

        if let Some(old) = next_version.checked_sub(2) {
            let _ = fs::remove_dir_all(store::tables_dir(&project, state_id, old));
        }

        Ok((project, state_id, state))
    }

    fn page<'a>(
        &'a self,
        ctx: &'a ConnectorContext<'a>,
        req: &'a PreviewRequest,
        short: bool,
    ) -> BoxFuture<'a, Result<PreviewPage, ConnectorError>> {
        Box::pin(async move {
            let (project, state_id, state) = self.ensure_synced(ctx, false).await?;
            let files = store::table_files(&project, state_id, &state);
            let index = table_index(&state.tables, &req.table)?;
            let table = &state.tables[index];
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
                table: files[index].clone(),
                offset,
                limit: page_size.saturating_add(1),
                sort,
                short,
            };
            let mut sink = CollectSink::for_preview(page_size);
            let mut stopped_by_oversized_next = false;
            match self
                .run_stream_job(ctx, &project, job, PAGE_TIMEOUT, &mut sink)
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
        wall_time: Duration,
        sink: &mut dyn ResultSink,
    ) -> Result<(), ConnectorError> {
        let dir = JobDir::create(project).map_err(|_| internal("cannot prepare the job"))?;
        let mut handler = SheetStreamHandler {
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
                    "the imported Google Sheet data cannot be read",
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
                tracing::warn!(reason, "a query of a Google Sheet did not finish");
                Err(internal("the query failed"))
            }
        }
    }
}

fn parse_spreadsheet_id(config: &Value) -> Result<String, ConnectorError> {
    let Some(raw) = config.get("spreadsheet_id").and_then(Value::as_str) else {
        return Err(ConnectorError::invalid_config(
            "spreadsheet_id must be a Google Sheet ID",
        ));
    };
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 256
        || !trimmed
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
    {
        return Err(ConnectorError::invalid_config(
            "spreadsheet_id is not a valid Google Sheet ID",
        ));
    }
    Ok(trimmed.to_owned())
}

fn parse_refresh_interval_minutes(config: &Value) -> Result<u64, ConnectorError> {
    let Some(value) = config.get("refresh_interval_minutes") else {
        return Ok(DEFAULT_REFRESH_INTERVAL_MINUTES as u64);
    };
    if value.is_null() {
        return Ok(DEFAULT_REFRESH_INTERVAL_MINUTES as u64);
    }
    let Some(mins) = value.as_i64() else {
        return Err(ConnectorError::invalid_config(
            "refresh_interval_minutes must be a whole number",
        ));
    };
    if !(MIN_REFRESH_INTERVAL_MINUTES..=MAX_REFRESH_INTERVAL_MINUTES).contains(&mins) {
        return Err(ConnectorError::invalid_config(format!(
            "refresh_interval_minutes must be between {MIN_REFRESH_INTERVAL_MINUTES} and {MAX_REFRESH_INTERVAL_MINUTES}"
        )));
    }
    Ok(mins as u64)
}

fn internal(message: impl Into<String>) -> ConnectorError {
    ConnectorError::new(ConnectorErrorCode::Internal, message)
}

fn map_google_error(error: GoogleApiError) -> ConnectorError {
    match error {
        GoogleApiError::Unauthorized => {
            ConnectorError::authentication_failed("Google access expired or was revoked")
                .with_hint("connectors.google_sheets.errors.reconnect_required")
        }
        GoogleApiError::PermissionDenied | GoogleApiError::NotFound => ConnectorError::new(
            ConnectorErrorCode::PermissionDenied,
            "Data2Dash cannot read this Google Sheet; pick it again with Google Picker",
        )
        .with_hint("connectors.google_sheets.errors.no_file_access"),
        GoogleApiError::TooManySheets
        | GoogleApiError::TooManyRows
        | GoogleApiError::TooManyColumns
        | GoogleApiError::TooLarge => ConnectorError::new(
            ConnectorErrorCode::CatalogTooLarge,
            "the Google Sheet is too large",
        ),
        GoogleApiError::Timeout => ConnectorError::new(
            ConnectorErrorCode::QueryTimeout,
            "Google Sheets did not answer in time",
        ),
        GoogleApiError::Cancelled => ConnectorError::cancelled(),
        GoogleApiError::Network => ConnectorError::new(
            ConnectorErrorCode::NetworkUnreachable,
            "could not reach Google Sheets",
        ),
        GoogleApiError::InvalidResponse => ConnectorError::new(
            ConnectorErrorCode::CorruptedFile,
            "Google Sheets returned an unreadable response",
        ),
    }
}

fn map_file_error(code: FileErrorCode) -> ConnectorError {
    match code {
        FileErrorCode::TooManySheets
        | FileErrorCode::TooManyTables
        | FileErrorCode::TooManyRows
        | FileErrorCode::TooManyColumns => ConnectorError::new(
            ConnectorErrorCode::CatalogTooLarge,
            "the Google Sheet exceeds table or column limits",
        ),
        FileErrorCode::WorkerTimeout => ConnectorError::new(
            ConnectorErrorCode::QueryTimeout,
            "converting the Google Sheet took too long",
        ),
        FileErrorCode::WorkerOutOfMemory => {
            internal("converting the Google Sheet needed too much memory")
        }
        FileErrorCode::Interrupted => ConnectorError::cancelled(),
        _ => ConnectorError::new(
            ConnectorErrorCode::CorruptedFile,
            "the Google Sheet values could not be converted",
        ),
    }
}

fn discovered(table: &ImportedTable) -> DiscoveredTable {
    DiscoveredTable {
        database_name: String::new(),
        schema_name: String::new(),
        name: table.name.clone(),
        kind: TableKind::Sheet,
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

fn param(param: &QueryParam) -> Param {
    match param {
        QueryParam::Null => Param::Null,
        QueryParam::Boolean(value) => Param::Boolean(*value),
        QueryParam::Int64(value) => Param::Int64(*value),
        QueryParam::Float64(value) => Param::Float64(*value),
        QueryParam::Decimal(value) | QueryParam::Text(value) | QueryParam::Timestamp(value) => {
            Param::Text(value.clone())
        }
        QueryParam::Date(value) => Param::Text(value.to_string()),
        QueryParam::Bytes(value) => Param::Bytes(value.clone()),
    }
}

impl Connector for GoogleSheetsConnector {
    fn descriptor(&self) -> ConnectorDescriptor {
        ConnectorDescriptor {
            kind: "google_sheets".to_owned(),
            display_name_key: "connectors.google_sheets.name".to_owned(),
            description_key: "connectors.google_sheets.description".to_owned(),
            category: ConnectorCategory::Cloud,
            dialect: Some(SqlDialect::DuckDb),
            hierarchy: CatalogHierarchy::TableOnly,
            supports_preview: true,
            supports_query: true,
            fields: vec![
                FieldSpec {
                    key: "spreadsheet_id".to_owned(),
                    label_key: "connectors.google_sheets.fields.spreadsheet_id".to_owned(),
                    help_key: Some(
                        "connectors.google_sheets.fields.spreadsheet_id_help".to_owned(),
                    ),
                    placeholder: None,
                    kind: FieldKind::Text,
                    group: FieldGroup::Connection,
                    required: true,
                    secret: false,
                    destination: false,
                    default_value: None,
                    validation: Some(FieldValidation {
                        min: None,
                        max: None,
                        max_length: Some(256),
                        pattern: Some("[A-Za-z0-9_-]+".to_owned()),
                    }),
                    options: Vec::new(),
                },
                FieldSpec {
                    key: "refresh_interval_minutes".to_owned(),
                    label_key: "connectors.google_sheets.fields.refresh_interval_minutes"
                        .to_owned(),
                    help_key: Some(
                        "connectors.google_sheets.fields.refresh_interval_minutes_help".to_owned(),
                    ),
                    placeholder: None,
                    kind: FieldKind::Number,
                    group: FieldGroup::Advanced,
                    required: false,
                    secret: false,
                    destination: false,
                    default_value: Some(serde_json::json!(DEFAULT_REFRESH_INTERVAL_MINUTES)),
                    validation: Some(FieldValidation {
                        min: Some(MIN_REFRESH_INTERVAL_MINUTES),
                        max: Some(MAX_REFRESH_INTERVAL_MINUTES),
                        max_length: None,
                        pattern: None,
                    }),
                    options: Vec::new(),
                },
                FieldSpec {
                    key: "oauth_token".to_owned(),
                    label_key: "connectors.google_sheets.fields.oauth_token".to_owned(),
                    help_key: None,
                    placeholder: None,
                    kind: FieldKind::Password,
                    group: FieldGroup::Authentication,
                    required: true,
                    secret: true,
                    destination: false,
                    default_value: None,
                    validation: None,
                    options: Vec::new(),
                },
            ],
            presets: Vec::new(),
            connection_url: None,
            file_input: None,
            oauth: Some(OauthSpec {
                provider: "google".to_owned(),
                picker: true,
            }),
            read_only_sql: None,
        }
    }

    fn validate_config(&self, config: &Value) -> Result<(), ConnectorError> {
        parse_spreadsheet_id(config)?;
        parse_refresh_interval_minutes(config)?;
        Ok(())
    }

    fn static_warnings(&self, _config: &Value) -> Vec<SourceWarning> {
        Vec::new()
    }

    fn test_connection<'a>(
        &'a self,
        ctx: &'a ConnectorContext<'a>,
    ) -> BoxFuture<'a, Result<TestSourceAnswer, ConnectorError>> {
        Box::pin(async move {
            let started = Instant::now();
            let spreadsheet_id = parse_spreadsheet_id(ctx.config)?;
            let mut token = Self::parse_token(ctx.secrets)?;
            let meta = self
                .with_drive_meta(ctx, &spreadsheet_id, &mut token)
                .await?;
            if !meta.is_spreadsheet() {
                return Err(ConnectorError::invalid_config(
                    "the selected file is not a Google Sheet",
                )
                .with_hint("connectors.google_sheets.errors.not_a_spreadsheet"));
            }
            match self
                .api
                .list_grid_sheets(&token.access_token, &spreadsheet_id, &ctx.cancel)
                .await
            {
                Ok(_) => {}
                Err(GoogleApiError::Unauthorized) => {
                    self.refresh_token(ctx, &mut token).await?;
                    self.api
                        .list_grid_sheets(&token.access_token, &spreadsheet_id, &ctx.cancel)
                        .await
                        .map_err(map_google_error)?;
                }
                Err(err) => return Err(map_google_error(err)),
            }
            Ok(TestSourceAnswer {
                ok: true,
                server_version: None,
                latency_ms: Some(u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)),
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
            let (_, _, state) = self.ensure_synced(ctx, true).await?;
            let mut column_count = 0u64;
            for table in &state.tables {
                column_count += table.columns.len() as u64;
                sink.push_table(discovered(table)).await?;
            }
            Ok(DiscoverSummary {
                schema_count: 1,
                table_count: state.tables.len() as u64,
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
            let (project, state_id, state) = self.ensure_synced(ctx, false).await?;
            let job = Job::Query {
                tables: store::table_files(&project, state_id, &state),
                sql: resolved.sql().to_owned(),
                params: req.params.iter().map(param).collect(),
            };
            self.run_stream_job(ctx, &project, job, req.clamped_timeout(), sink)
                .await
                .map_err(|err| resolved.map_error(err))
        })
    }
}

struct SheetStreamHandler<'a> {
    column_count: usize,
    sink: &'a mut dyn ResultSink,
}

impl StreamHandler for SheetStreamHandler<'_> {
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
                .map_err(|_| internal("malformed row from sheet worker"))?;
            self.sink.row_json(line).await
        })
    }

    fn on_row_exceeded_cap<'a>(&'a mut self) -> BoxFuture<'a, Result<Flow, ConnectorError>> {
        Box::pin(async move { self.sink.row_exceeded_cap().await })
    }
}
