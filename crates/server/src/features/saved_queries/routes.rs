use axum::{
    Json,
    extract::{Path, Query, State, rejection::QueryRejection},
    http::StatusCode,
};
use data2dash_protocol::queries::MAX_QUERY_SQL_BYTES;
use uuid::Uuid;

use super::{
    queries::{
        self, CreateSavedQueryOutcome, NewSavedQuery, UpdateSavedQueryFields,
        UpdateSavedQueryOutcome,
    },
    types::{CreateSavedQuery, ListSavedQueriesQuery, SavedQuery, UpdateSavedQuery},
};
use crate::{
    error::{ApiError, ErrorBody},
    features::{
        accounts::CurrentUser,
        projects::{ProjectPermission, require_project_access},
        sources::find_source,
    },
    state::AppState,
};

const MAX_NAME_LEN: usize = 63;
const MAX_DESCRIPTION_CHARS: usize = 2_000;

fn not_found() -> ApiError {
    ApiError::from_status(StatusCode::NOT_FOUND)
}

fn is_valid_query_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    if bytes.is_empty() || bytes.len() > MAX_NAME_LEN {
        return false;
    }
    (bytes[0].is_ascii_alphabetic() || bytes[0] == b'_')
        && bytes[1..]
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'_')
}

fn validate_name(raw: &str) -> Result<&str, ApiError> {
    let trimmed = raw.trim();
    if !is_valid_query_name(trimmed) {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "saved_query_name_invalid",
        ));
    }
    Ok(trimmed)
}

fn validate_sql(raw: &str) -> Result<(), ApiError> {
    if raw.len() > MAX_QUERY_SQL_BYTES {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "sql_too_large"));
    }
    if raw.contains('\0') || raw.trim().is_empty() {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "invalid_request"));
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

/// Lists saved SQL queries in a project, newest updated first.
#[utoipa::path(
    get,
    path = "/api/v1/projects/{project_id}/saved-queries",
    params(
        ("project_id" = Uuid, Path),
        ("source_id" = Option<Uuid>, Query),
    ),
    responses((status = OK, body = [SavedQuery]), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn list_saved_queries(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(project_id): Path<Uuid>,
    query: Result<Query<ListSavedQueriesQuery>, QueryRejection>,
) -> Result<Json<Vec<SavedQuery>>, ApiError> {
    let access = require_project_access(
        &state.db,
        user.id,
        project_id,
        ProjectPermission::RunQueries,
    )
    .await?;

    let Query(params) =
        query.map_err(|_| ApiError::new(StatusCode::BAD_REQUEST, "invalid_request"))?;
    let rows = queries::list_saved_queries(&state.db, access.project_id, params.source_id).await?;
    Ok(Json(rows.into_iter().map(SavedQuery::from).collect()))
}

/// Creates a saved SQL query in a project.
#[utoipa::path(
    post,
    path = "/api/v1/projects/{project_id}/saved-queries",
    params(("project_id" = Uuid, Path)),
    request_body = CreateSavedQuery,
    responses((status = CREATED, body = SavedQuery), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn create_saved_query(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(project_id): Path<Uuid>,
    Json(body): Json<CreateSavedQuery>,
) -> Result<(StatusCode, Json<SavedQuery>), ApiError> {
    let access = require_project_access(
        &state.db,
        user.id,
        project_id,
        ProjectPermission::RunQueries,
    )
    .await?;

    let name = validate_name(&body.name)?;
    validate_sql(&body.sql)?;
    let description = validate_description(body.description)?;

    if let Some(source_id) = body.source_id
        && find_source(&state.db, access.project_id, source_id)
            .await?
            .is_none()
    {
        return Err(not_found());
    }

    match queries::create_saved_query(
        &state.db,
        NewSavedQuery {
            id: Uuid::now_v7(),
            project_id: access.project_id,
            source_id: body.source_id,
            name,
            sql: &body.sql,
            description: description.as_deref(),
            created_by: Some(user.id),
        },
    )
    .await?
    {
        CreateSavedQueryOutcome::Created(row) => {
            Ok((StatusCode::CREATED, Json(SavedQuery::from(row))))
        }
        CreateSavedQueryOutcome::NameTaken => Err(ApiError::new(
            StatusCode::CONFLICT,
            "saved_query_name_taken",
        )),
        CreateSavedQueryOutcome::SourceNotFound => Err(not_found()),
    }
}

/// Returns a single saved SQL query.
#[utoipa::path(
    get,
    path = "/api/v1/projects/{project_id}/saved-queries/{query_id}",
    params(("project_id" = Uuid, Path), ("query_id" = Uuid, Path)),
    responses((status = OK, body = SavedQuery), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn get_saved_query(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((project_id, query_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<SavedQuery>, ApiError> {
    let access = require_project_access(
        &state.db,
        user.id,
        project_id,
        ProjectPermission::RunQueries,
    )
    .await?;

    let row = queries::get_by_id(&state.db, access.project_id, query_id)
        .await?
        .ok_or_else(not_found)?;
    Ok(Json(SavedQuery::from(row)))
}

/// Updates a saved SQL query's source, name, SQL text, or description.
#[utoipa::path(
    patch,
    path = "/api/v1/projects/{project_id}/saved-queries/{query_id}",
    params(("project_id" = Uuid, Path), ("query_id" = Uuid, Path)),
    request_body = UpdateSavedQuery,
    responses((status = OK, body = SavedQuery), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn update_saved_query(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((project_id, query_id)): Path<(Uuid, Uuid)>,
    Json(body): Json<UpdateSavedQuery>,
) -> Result<Json<SavedQuery>, ApiError> {
    let access = require_project_access(
        &state.db,
        user.id,
        project_id,
        ProjectPermission::RunQueries,
    )
    .await?;

    let name = body.name.as_deref().map(validate_name).transpose()?;
    if let Some(sql) = body.sql.as_deref() {
        validate_sql(sql)?;
    }
    let description = body.description.map(validate_description).transpose()?;

    if let Some(Some(source_id)) = body.source_id
        && find_source(&state.db, access.project_id, source_id)
            .await?
            .is_none()
    {
        return Err(not_found());
    }

    let fields = UpdateSavedQueryFields {
        source_id: body.source_id,
        name,
        sql: body.sql.as_deref(),
        description: description.as_ref().map(|opt| opt.as_deref()),
    };

    match queries::update_saved_query(&state.db, access.project_id, query_id, fields).await? {
        UpdateSavedQueryOutcome::Updated(row) => Ok(Json(SavedQuery::from(row))),
        UpdateSavedQueryOutcome::NotFound | UpdateSavedQueryOutcome::SourceNotFound => {
            Err(not_found())
        }
        UpdateSavedQueryOutcome::NameTaken => Err(ApiError::new(
            StatusCode::CONFLICT,
            "saved_query_name_taken",
        )),
    }
}

/// Deletes a saved SQL query.
#[utoipa::path(
    delete,
    path = "/api/v1/projects/{project_id}/saved-queries/{query_id}",
    params(("project_id" = Uuid, Path), ("query_id" = Uuid, Path)),
    responses((status = NO_CONTENT), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn delete_saved_query(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((project_id, query_id)): Path<(Uuid, Uuid)>,
) -> Result<StatusCode, ApiError> {
    let access = require_project_access(
        &state.db,
        user.id,
        project_id,
        ProjectPermission::RunQueries,
    )
    .await?;

    if !queries::delete_saved_query(&state.db, access.project_id, query_id).await? {
        return Err(not_found());
    }
    Ok(StatusCode::NO_CONTENT)
}
