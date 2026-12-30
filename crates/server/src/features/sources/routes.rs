use std::time::Duration;

use axum::{
    Json,
    extract::{Path, Query, State, rejection::QueryRejection},
    http::StatusCode,
};
use data2dash_protocol::{
    CallError,
    sources::{
        CheckSourceConfig, ListConnectors, ListImportFiles, MAX_SOURCE_CONFIG_BYTES,
        PutSourceSecret, SealedSecret, TestSource,
    },
};
use serde_json::Value;
use uuid::Uuid;

use super::{
    deletions,
    discovery::{self, DiscoveryJobInput},
    queries::{self, CreateSourceOutcome, SourceRow, UpdateSourceOutcome},
    types::{
        CatalogColumn, CatalogSchema, CatalogTable, ConnectorDescriptorDto, CreateSource,
        DiscoveryAccepted, DiscoveryStatus, ImportFilesAnswer, ListTablesQuery, Source,
        TestSavedSourceInput, TestSourceInput, TestSourceResult, UpdateDescription, UpdateSource,
    },
};
use crate::{
    error::{ApiError, ErrorBody},
    features::{
        accounts::CurrentUser,
        projects::{ProjectPermission, require_project_access},
    },
    state::AppState,
};

const MAX_SOURCE_NAME_CHARS: usize = 80;
const MAX_DESCRIPTION_CHARS: usize = 2_000;
const RPC_TIMEOUT: Duration = Duration::from_secs(30);

fn not_found() -> ApiError {
    ApiError::from_status(StatusCode::NOT_FOUND)
}

fn validate_name(raw: &str) -> Result<String, ApiError> {
    let trimmed = raw.trim();
    let count = trimmed.chars().count();
    if !(1..=MAX_SOURCE_NAME_CHARS).contains(&count) || trimmed.contains(char::is_control) {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "source_name_invalid",
        ));
    }
    Ok(trimmed.to_owned())
}

fn validate_kind(raw: &str) -> Result<String, ApiError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 64 || trimmed.contains(char::is_control) {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "connector_not_found",
        ));
    }
    Ok(trimmed.to_owned())
}

fn validate_config(config: &Value) -> Result<(), ApiError> {
    if !config.is_object() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "source_config_invalid",
        ));
    }
    let size = serde_json::to_vec(config)
        .map(|bytes| bytes.len())
        .unwrap_or(usize::MAX);
    if size > MAX_SOURCE_CONFIG_BYTES {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "source_config_invalid",
        ));
    }
    Ok(())
}

fn validate_description(raw: Option<String>) -> Result<Option<String>, ApiError> {
    let Some(text) = raw else {
        return Ok(None);
    };
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.chars().count() > MAX_DESCRIPTION_CHARS
        || trimmed
            .chars()
            .any(|ch| ch.is_control() && ch != '\n' && ch != '\r' && ch != '\t')
    {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "description_too_long",
        ));
    }
    Ok(Some(trimmed.to_owned()))
}

fn map_call_error(err: CallError) -> ApiError {
    if let CallError::Failed(ref failure) = err {
        match failure.code.as_str() {
            "connector_not_found" => {
                return ApiError::new(StatusCode::BAD_REQUEST, "connector_not_found");
            }
            "source_config_invalid" => {
                return ApiError::new(StatusCode::BAD_REQUEST, "source_config_invalid");
            }
            "source_secret_required" => {
                return ApiError::new(StatusCode::BAD_REQUEST, "source_secret_required");
            }
            "source_deleted" => return not_found(),
            "secret_decryption_failed" => {
                return ApiError::new(StatusCode::BAD_REQUEST, "secret_decryption_failed");
            }
            _ => {}
        }
    }
    ApiError::from(err)
}

pub(crate) async fn require_project_runner(
    state: &AppState,
    project_id: Uuid,
    owner_id: Uuid,
) -> Result<Uuid, ApiError> {
    let Some(runner_id) = queries::project_runner(&state.db, project_id, owner_id).await? else {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "project_no_runner"));
    };
    if !queries::runner_owned_and_paired(&state.db, runner_id, owner_id).await? {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "runner_not_found"));
    }
    Ok(runner_id)
}

/// The runner checks the settings before the server stores them, so that no secret in a wrong field
/// reaches the database.
async fn check_config(
    state: &AppState,
    runner_id: Uuid,
    request: CheckSourceConfig,
) -> Result<(), ApiError> {
    let call = state
        .runners
        .call(runner_id, request, RPC_TIMEOUT)
        .await
        .map_err(map_call_error)?;
    call.answer().await.map_err(map_call_error)?;
    Ok(())
}

async fn put_secret(
    state: &AppState,
    runner_id: Uuid,
    request: PutSourceSecret,
) -> Result<(), ApiError> {
    let call = state
        .runners
        .call(runner_id, request, RPC_TIMEOUT)
        .await
        .map_err(map_call_error)?;
    call.answer().await.map_err(map_call_error)?;
    Ok(())
}

/// Runs work in a task of its own, because a browser that leaves would stop it halfway.
async fn to_the_end<T: Send + 'static>(
    state: &AppState,
    work: impl Future<Output = Result<T, ApiError>> + Send + 'static,
) -> Result<T, ApiError> {
    state
        .connections
        .spawn(work)
        .await
        .map_err(|_| ApiError::from_status(StatusCode::INTERNAL_SERVER_ERROR))?
}

/// Lists connector descriptors exposed by the project's attached runner.
#[utoipa::path(
    get,
    path = "/api/v1/projects/{project_id}/connectors",
    params(("project_id" = Uuid, Path)),
    responses((status = OK, body = [ConnectorDescriptorDto]), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn list_connectors(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(project_id): Path<Uuid>,
) -> Result<Json<Vec<ConnectorDescriptorDto>>, ApiError> {
    let access = require_project_access(
        &state.db,
        user.id,
        project_id,
        ProjectPermission::ManageSources,
    )
    .await?;
    let runner_id = require_project_runner(&state, access.project_id, access.owner_id).await?;
    let call = state
        .runners
        .call(runner_id, ListConnectors {}, RPC_TIMEOUT)
        .await
        .map_err(map_call_error)?;
    let descriptors = call.answer().await.map_err(map_call_error)?;
    let visible = descriptors.into_iter().filter(|descriptor| {
        !matches!(
            descriptor
                .oauth
                .as_ref()
                .map(|oauth| oauth.provider.as_str()),
            Some("google")
        ) || state.config.google_sheets_ready()
    });
    Ok(Json(visible.map(Into::into).collect()))
}

/// Lists SQLite database files inside the runner's `/data/import` directory.
#[utoipa::path(
    get,
    path = "/api/v1/projects/{project_id}/import-files",
    params(("project_id" = Uuid, Path)),
    responses((status = OK, body = ImportFilesAnswer), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn list_import_files(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(project_id): Path<Uuid>,
) -> Result<Json<ImportFilesAnswer>, ApiError> {
    let access = require_project_access(
        &state.db,
        user.id,
        project_id,
        ProjectPermission::ManageSources,
    )
    .await?;
    let runner_id = require_project_runner(&state, access.project_id, access.owner_id).await?;
    let call = state
        .runners
        .call(runner_id, ListImportFiles {}, RPC_TIMEOUT)
        .await
        .map_err(map_call_error)?;
    let answer = call.answer().await.map_err(map_call_error)?;
    Ok(Json(answer.into()))
}

/// Tests unsaved source settings on the project's attached runner without storing anything.
#[utoipa::path(
    post,
    path = "/api/v1/projects/{project_id}/sources/test",
    params(("project_id" = Uuid, Path)),
    request_body = TestSourceInput,
    responses((status = OK, body = TestSourceResult), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn test_transient_source(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(project_id): Path<Uuid>,
    Json(body): Json<TestSourceInput>,
) -> Result<Json<TestSourceResult>, ApiError> {
    let access = require_project_access(
        &state.db,
        user.id,
        project_id,
        ProjectPermission::ManageSources,
    )
    .await?;
    let kind = validate_kind(&body.kind)?;
    if kind == "google_sheets" && !state.config.google_sheets_ready() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "oauth_not_configured",
        ));
    }
    validate_config(&body.config)?;
    let sealed_secret = body
        .sealed_secret
        .map(super::types::SealedSecretInput::into_protocol)
        .transpose()?;
    let runner_id = require_project_runner(&state, access.project_id, access.owner_id).await?;

    let call = state
        .runners
        .call(
            runner_id,
            TestSource {
                project_id: access.project_id,
                source_id: None,
                kind,
                config: body.config,
                sealed_secret,
            },
            RPC_TIMEOUT,
        )
        .await
        .map_err(map_call_error)?;
    let answer = call.answer().await.map_err(map_call_error)?;
    Ok(Json(answer.into()))
}

/// Lists all sources belonging to a project.
#[utoipa::path(
    get,
    path = "/api/v1/projects/{project_id}/sources",
    params(("project_id" = Uuid, Path)),
    responses((status = OK, body = [Source]), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn list_sources(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(project_id): Path<Uuid>,
) -> Result<Json<Vec<Source>>, ApiError> {
    let access = require_project_access(
        &state.db,
        user.id,
        project_id,
        ProjectPermission::BrowseSources,
    )
    .await?;
    let rows = queries::list_sources(&state.db, access.project_id).await?;
    Ok(Json(rows.into_iter().map(Source::from).collect()))
}

/// Creates a source, delivers any sealed secret directly to the runner, and starts discovery.
#[utoipa::path(
    post,
    path = "/api/v1/projects/{project_id}/sources",
    params(("project_id" = Uuid, Path)),
    request_body = CreateSource,
    responses((status = CREATED, body = Source), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn create_source(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(project_id): Path<Uuid>,
    Json(body): Json<CreateSource>,
) -> Result<(StatusCode, Json<Source>), ApiError> {
    let access = require_project_access(
        &state.db,
        user.id,
        project_id,
        ProjectPermission::ManageSources,
    )
    .await?;
    let name = validate_name(&body.name)?;
    let kind = validate_kind(&body.kind)?;
    if kind == "google_sheets" && !state.config.google_sheets_ready() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "oauth_not_configured",
        ));
    }
    validate_config(&body.config)?;
    let sealed_secret = body
        .sealed_secret
        .map(super::types::SealedSecretInput::into_protocol)
        .transpose()?;
    let runner_id = require_project_runner(&state, access.project_id, access.owner_id).await?;

    let check = CheckSourceConfig {
        project_id: access.project_id,
        source_id: None,
        kind: kind.clone(),
        config: body.config.clone(),
    };
    check_config(&state, runner_id, check).await?;

    let new = NewSource {
        project_id: access.project_id,
        runner_id,
        name,
        kind,
        config: body.config,
        sealed_secret,
    };
    let source = to_the_end(&state, store_new_source(state.clone(), new)).await?;
    Ok((StatusCode::CREATED, Json(source)))
}

struct NewSource {
    project_id: Uuid,
    runner_id: Uuid,
    name: String,
    kind: String,
    config: Value,
    sealed_secret: Option<SealedSecret>,
}

async fn store_new_source(state: AppState, new: NewSource) -> Result<Source, ApiError> {
    let source_id = Uuid::now_v7();
    let row = match queries::create_source(
        &state.db,
        source_id,
        new.project_id,
        new.runner_id,
        &new.name,
        &new.kind,
        &new.config,
    )
    .await?
    {
        CreateSourceOutcome::Created(row) => *row,
        CreateSourceOutcome::LimitReached => {
            return Err(ApiError::new(StatusCode::CONFLICT, "too_many_sources"));
        }
        CreateSourceOutcome::NameTaken => {
            return Err(ApiError::new(StatusCode::CONFLICT, "source_name_taken"));
        }
        CreateSourceOutcome::RunnerChanged => {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "project_runner_changed",
            ));
        }
    };

    if let Some(sealed_secret) = new.sealed_secret {
        let put = PutSourceSecret {
            idempotency_key: Uuid::now_v7(),
            project_id: new.project_id,
            source_id,
            kind: new.kind,
            config: new.config,
            sealed_secret,
        };
        if let Err(error) = put_secret(&state, new.runner_id, put).await {
            // The runner may have stored the secret although its answer is missing.
            // Another delete may have been faster, and has queued it then.
            let _ = remove_source(state, new.project_id, source_id).await;
            return Err(error);
        }
    }

    let _ = discovery::start_discovery(
        &state,
        DiscoveryJobInput {
            project_id: new.project_id,
            source_id: row.id,
            runner_id: row.runner_id,
            kind: row.kind.clone(),
            config: row.config.clone(),
        },
    )
    .await;

    let refreshed = queries::find_source(&state.db, new.project_id, source_id)
        .await?
        .unwrap_or(row);
    Ok(Source::from(refreshed))
}

/// Returns one source.
#[utoipa::path(
    get,
    path = "/api/v1/projects/{project_id}/sources/{source_id}",
    params(("project_id" = Uuid, Path), ("source_id" = Uuid, Path)),
    responses((status = OK, body = Source), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn get_source(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((project_id, source_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<Source>, ApiError> {
    let access = require_project_access(
        &state.db,
        user.id,
        project_id,
        ProjectPermission::BrowseSources,
    )
    .await?;
    let row = queries::find_source(&state.db, access.project_id, source_id)
        .await?
        .ok_or_else(not_found)?;
    Ok(Json(Source::from(row)))
}

/// Updates a source's name, non-secret configuration, or sealed secret.
#[utoipa::path(
    patch,
    path = "/api/v1/projects/{project_id}/sources/{source_id}",
    params(("project_id" = Uuid, Path), ("source_id" = Uuid, Path)),
    request_body = UpdateSource,
    responses((status = OK, body = Source), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn update_source(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((project_id, source_id)): Path<(Uuid, Uuid)>,
    Json(body): Json<UpdateSource>,
) -> Result<Json<Source>, ApiError> {
    let access = require_project_access(
        &state.db,
        user.id,
        project_id,
        ProjectPermission::ManageSources,
    )
    .await?;
    let existing = queries::find_source(&state.db, access.project_id, source_id)
        .await?
        .ok_or_else(not_found)?;

    let name = body.name.as_deref().map(validate_name).transpose()?;
    if let Some(config) = &body.config {
        validate_config(config)?;
    }
    let sealed_secret = body
        .sealed_secret
        .map(super::types::SealedSecretInput::into_protocol)
        .transpose()?;

    if let Some(ref candidate_name) = name
        && queries::source_name_taken(&state.db, access.project_id, source_id, candidate_name)
            .await?
    {
        return Err(ApiError::new(StatusCode::CONFLICT, "source_name_taken"));
    }

    if (body.config.is_some() || sealed_secret.is_some())
        && !queries::runner_owned_and_paired(&state.db, existing.runner_id, access.owner_id).await?
    {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "runner_not_found"));
    }

    let changes = SourceChanges {
        source: existing,
        name,
        config: body.config,
        sealed_secret,
    };
    let source = to_the_end(&state, store_source_changes(state.clone(), changes)).await?;
    Ok(Json(source))
}

struct SourceChanges {
    source: SourceRow,
    name: Option<String>,
    config: Option<Value>,
    sealed_secret: Option<SealedSecret>,
}

async fn store_source_changes(state: AppState, changes: SourceChanges) -> Result<Source, ApiError> {
    let SourceChanges {
        source,
        name,
        config,
        sealed_secret,
    } = changes;

    let connection_changed = config.is_some() || sealed_secret.is_some();

    if let Some(sealed_secret) = sealed_secret {
        // A lost answer leaves no secret behind: the source still exists, and its deletion also
        // deletes the secret.
        let put = PutSourceSecret {
            idempotency_key: Uuid::now_v7(),
            project_id: source.project_id,
            source_id: source.id,
            kind: source.kind.clone(),
            config: config.as_ref().unwrap_or(&source.config).clone(),
            sealed_secret,
        };
        put_secret(&state, source.runner_id, put).await?;
    } else if let Some(config) = &config {
        let check = CheckSourceConfig {
            project_id: source.project_id,
            source_id: Some(source.id),
            kind: source.kind.clone(),
            config: config.clone(),
        };
        check_config(&state, source.runner_id, check).await?;
    }

    if name.is_none() && config.is_none() {
        if connection_changed {
            state.query_runs.cancel_source(source.id);
        }
        return Ok(Source::from(source));
    }
    match queries::update_source(
        &state.db,
        source.project_id,
        source.id,
        name.as_deref(),
        config.as_ref(),
    )
    .await?
    {
        UpdateSourceOutcome::Updated(row) => {
            if connection_changed {
                state.query_runs.cancel_source(source.id);
            }
            Ok(Source::from(*row))
        }
        UpdateSourceOutcome::NotFound => Err(not_found()),
        UpdateSourceOutcome::NameTaken => {
            Err(ApiError::new(StatusCode::CONFLICT, "source_name_taken"))
        }
    }
}

/// Deletes a source and removes its secret from the runner immediately or on reconnect.
#[utoipa::path(
    delete,
    path = "/api/v1/projects/{project_id}/sources/{source_id}",
    params(("project_id" = Uuid, Path), ("source_id" = Uuid, Path)),
    responses((status = NO_CONTENT), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn delete_source(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((project_id, source_id)): Path<(Uuid, Uuid)>,
) -> Result<StatusCode, ApiError> {
    let access = require_project_access(
        &state.db,
        user.id,
        project_id,
        ProjectPermission::ManageSources,
    )
    .await?;
    to_the_end(
        &state,
        remove_source(state.clone(), access.project_id, source_id),
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn remove_source(state: AppState, project_id: Uuid, source_id: Uuid) -> Result<(), ApiError> {
    state.sources.cancel(source_id);
    state.query_runs.cancel_source(source_id);
    let pending = queries::delete_source_and_enqueue_secret(&state.db, project_id, source_id)
        .await?
        .ok_or_else(not_found)?;
    deletions::flush_one_deletion(&state, pending.id, pending.runner_id, pending.source_id).await;
    Ok(())
}

/// Tests a saved source using its stored secret or optional override inputs.
#[utoipa::path(
    post,
    path = "/api/v1/projects/{project_id}/sources/{source_id}/test",
    params(("project_id" = Uuid, Path), ("source_id" = Uuid, Path)),
    request_body = Option<TestSavedSourceInput>,
    responses((status = OK, body = TestSourceResult), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn test_saved_source(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((project_id, source_id)): Path<(Uuid, Uuid)>,
    body: Option<Json<TestSavedSourceInput>>,
) -> Result<Json<TestSourceResult>, ApiError> {
    let access = require_project_access(
        &state.db,
        user.id,
        project_id,
        ProjectPermission::ManageSources,
    )
    .await?;
    let source = queries::find_source(&state.db, access.project_id, source_id)
        .await?
        .ok_or_else(not_found)?;
    if !queries::runner_owned_and_paired(&state.db, source.runner_id, access.owner_id).await? {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "runner_not_found"));
    }

    let input = body.map(|Json(v)| v).unwrap_or_default();
    let config = match input.config {
        Some(cfg) => {
            validate_config(&cfg)?;
            cfg
        }
        None => source.config,
    };
    let sealed_secret = input
        .sealed_secret
        .map(super::types::SealedSecretInput::into_protocol)
        .transpose()?;

    let call = state
        .runners
        .call(
            source.runner_id,
            TestSource {
                project_id: access.project_id,
                source_id: Some(source.id),
                kind: source.kind,
                config,
                sealed_secret,
            },
            RPC_TIMEOUT,
        )
        .await
        .map_err(map_call_error)?;
    let answer = call.answer().await.map_err(map_call_error)?;
    Ok(Json(answer.into()))
}

/// Starts a background catalog refresh for a saved source.
#[utoipa::path(
    post,
    path = "/api/v1/projects/{project_id}/sources/{source_id}/refresh",
    params(("project_id" = Uuid, Path), ("source_id" = Uuid, Path)),
    responses((status = ACCEPTED, body = DiscoveryAccepted), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn refresh_source(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((project_id, source_id)): Path<(Uuid, Uuid)>,
) -> Result<(StatusCode, Json<DiscoveryAccepted>), ApiError> {
    let access = require_project_access(
        &state.db,
        user.id,
        project_id,
        ProjectPermission::ManageSources,
    )
    .await?;
    let source = queries::find_source(&state.db, access.project_id, source_id)
        .await?
        .ok_or_else(not_found)?;
    if !queries::runner_owned_and_paired(&state.db, source.runner_id, access.owner_id).await? {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "runner_not_found"));
    }
    if state.runners.get(source.runner_id).is_none() {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "runner_offline",
        ));
    }

    discovery::start_discovery(
        &state,
        DiscoveryJobInput {
            project_id: access.project_id,
            source_id: source.id,
            runner_id: source.runner_id,
            kind: source.kind,
            config: source.config,
        },
    )
    .await?;

    Ok((
        StatusCode::ACCEPTED,
        Json(DiscoveryAccepted {
            source_id: source.id,
            status: DiscoveryStatus::Running,
        }),
    ))
}

/// Lists discovered schemas for a source.
#[utoipa::path(
    get,
    path = "/api/v1/projects/{project_id}/sources/{source_id}/schemas",
    params(("project_id" = Uuid, Path), ("source_id" = Uuid, Path)),
    responses((status = OK, body = [CatalogSchema]), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn list_schemas(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((project_id, source_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<Vec<CatalogSchema>>, ApiError> {
    let access = require_project_access(
        &state.db,
        user.id,
        project_id,
        ProjectPermission::BrowseSources,
    )
    .await?;
    let _source = queries::find_source(&state.db, access.project_id, source_id)
        .await?
        .ok_or_else(not_found)?;
    let rows = queries::list_schemas(&state.db, source_id).await?;
    Ok(Json(rows.into_iter().map(CatalogSchema::from).collect()))
}

/// Lists discovered tables for a source with optional schema filter, search, and pagination.
#[utoipa::path(
    get,
    path = "/api/v1/projects/{project_id}/sources/{source_id}/tables",
    params(
        ("project_id" = Uuid, Path),
        ("source_id" = Uuid, Path),
        ("schema_id" = Option<Uuid>, Query),
        ("search" = Option<String>, Query),
        ("limit" = Option<i64>, Query),
        ("offset" = Option<i64>, Query),
    ),
    responses((status = OK, body = [CatalogTable]), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn list_tables(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((project_id, source_id)): Path<(Uuid, Uuid)>,
    query: Result<Query<ListTablesQuery>, QueryRejection>,
) -> Result<Json<Vec<CatalogTable>>, ApiError> {
    let access = require_project_access(
        &state.db,
        user.id,
        project_id,
        ProjectPermission::BrowseSources,
    )
    .await?;
    let _source = queries::find_source(&state.db, access.project_id, source_id)
        .await?
        .ok_or_else(not_found)?;
    let Query(params) = query.unwrap_or_default();
    let limit = params.limit.unwrap_or(100).clamp(1, 500);
    let offset = params.offset.unwrap_or(0).max(0);
    let search = params
        .search
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let rows = queries::list_tables(
        &state.db,
        source_id,
        params.schema_id,
        search,
        limit,
        offset,
    )
    .await?;
    Ok(Json(rows.into_iter().map(CatalogTable::from).collect()))
}

/// Returns one discovered table.
#[utoipa::path(
    get,
    path = "/api/v1/projects/{project_id}/sources/{source_id}/tables/{table_id}",
    params(
        ("project_id" = Uuid, Path),
        ("source_id" = Uuid, Path),
        ("table_id" = Uuid, Path),
    ),
    responses((status = OK, body = CatalogTable), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn get_table(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((project_id, source_id, table_id)): Path<(Uuid, Uuid, Uuid)>,
) -> Result<Json<CatalogTable>, ApiError> {
    let access = require_project_access(
        &state.db,
        user.id,
        project_id,
        ProjectPermission::BrowseSources,
    )
    .await?;
    let _source = queries::find_source(&state.db, access.project_id, source_id)
        .await?
        .ok_or_else(not_found)?;
    let row = queries::find_table(&state.db, source_id, table_id)
        .await?
        .ok_or_else(not_found)?;
    Ok(Json(CatalogTable::from(row)))
}

/// Lists discovered columns for a table.
#[utoipa::path(
    get,
    path = "/api/v1/projects/{project_id}/sources/{source_id}/tables/{table_id}/columns",
    params(
        ("project_id" = Uuid, Path),
        ("source_id" = Uuid, Path),
        ("table_id" = Uuid, Path),
    ),
    responses((status = OK, body = [CatalogColumn]), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn list_columns(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((project_id, source_id, table_id)): Path<(Uuid, Uuid, Uuid)>,
) -> Result<Json<Vec<CatalogColumn>>, ApiError> {
    let access = require_project_access(
        &state.db,
        user.id,
        project_id,
        ProjectPermission::BrowseSources,
    )
    .await?;
    let _source = queries::find_source(&state.db, access.project_id, source_id)
        .await?
        .ok_or_else(not_found)?;
    if !queries::table_exists(&state.db, source_id, table_id).await? {
        return Err(not_found());
    }
    let rows = queries::list_columns(&state.db, source_id, table_id).await?;
    Ok(Json(rows.into_iter().map(CatalogColumn::from).collect()))
}

/// Sets or clears the user-authored description on a discovered table.
#[utoipa::path(
    patch,
    path = "/api/v1/projects/{project_id}/sources/{source_id}/tables/{table_id}",
    params(
        ("project_id" = Uuid, Path),
        ("source_id" = Uuid, Path),
        ("table_id" = Uuid, Path),
    ),
    request_body = UpdateDescription,
    responses((status = OK, body = CatalogTable), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn update_table_description(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((project_id, source_id, table_id)): Path<(Uuid, Uuid, Uuid)>,
    Json(body): Json<UpdateDescription>,
) -> Result<Json<CatalogTable>, ApiError> {
    let access = require_project_access(
        &state.db,
        user.id,
        project_id,
        ProjectPermission::EditDescriptions,
    )
    .await?;
    let _source = queries::find_source(&state.db, access.project_id, source_id)
        .await?
        .ok_or_else(not_found)?;
    let description = validate_description(body.description)?;
    let row =
        queries::update_table_description(&state.db, source_id, table_id, description.as_deref())
            .await?
            .ok_or_else(not_found)?;
    Ok(Json(CatalogTable::from(row)))
}

/// Sets or clears the user-authored description on a discovered column.
#[utoipa::path(
    patch,
    path = "/api/v1/projects/{project_id}/sources/{source_id}/columns/{column_id}",
    params(
        ("project_id" = Uuid, Path),
        ("source_id" = Uuid, Path),
        ("column_id" = Uuid, Path),
    ),
    request_body = UpdateDescription,
    responses((status = OK, body = CatalogColumn), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn update_column_description(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((project_id, source_id, column_id)): Path<(Uuid, Uuid, Uuid)>,
    Json(body): Json<UpdateDescription>,
) -> Result<Json<CatalogColumn>, ApiError> {
    let access = require_project_access(
        &state.db,
        user.id,
        project_id,
        ProjectPermission::EditDescriptions,
    )
    .await?;
    let _source = queries::find_source(&state.db, access.project_id, source_id)
        .await?
        .ok_or_else(not_found)?;
    let description = validate_description(body.description)?;
    let row =
        queries::update_column_description(&state.db, source_id, column_id, description.as_deref())
            .await?
            .ok_or_else(not_found)?;
    Ok(Json(CatalogColumn::from(row)))
}
