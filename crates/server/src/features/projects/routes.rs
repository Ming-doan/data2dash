use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use serde::{Deserialize, Deserializer, Serialize};
use time::OffsetDateTime;
use utoipa::ToSchema;
use uuid::Uuid;

use super::{
    access::{ProjectAccessChangedEvent, ProjectPermission, ProjectRole, require_project_access},
    queries::{self, CreateOutcome, ProjectRow, UpdateOutcome},
    words,
};
use crate::{
    error::{ApiError, ErrorBody},
    features::accounts::CurrentUser,
    state::AppState,
};

const MAX_NAME_CHARACTERS: usize = 80;
/// Keeps lists responsive and prevents a single account from filling the server.
const MAX_PROJECTS_PER_OWNER: i64 = 100;

#[derive(Serialize, ToSchema)]
pub struct Project {
    id: Uuid,
    name: String,
    gradient_seed: String,
    #[schema(required)]
    runner_id: Option<Uuid>,
    role: ProjectRole,
    #[schema(required)]
    owner_name: Option<String>,
    member_count: i64,
    #[serde(with = "time::serde::rfc3339")]
    created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    updated_at: OffsetDateTime,
}

impl From<ProjectRow> for Project {
    fn from(row: ProjectRow) -> Self {
        Self {
            id: row.id,
            name: row.name,
            gradient_seed: row.gradient_seed,
            runner_id: row.runner_id,
            role: ProjectRole::from_db(&row.role).unwrap_or(ProjectRole::Viewer),
            owner_name: row.owner_name,
            member_count: row.member_count,
            created_at: row.created_at,
            updated_at: row.updated_at,
        }
    }
}

#[derive(Deserialize, ToSchema)]
pub struct CreateProject {
    /// 1 to 80 characters after trimming. Omit to generate a random adjective-noun name.
    name: Option<String>,
    /// A paired runner of the account.
    runner_id: Option<Uuid>,
}

fn double_option<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Deserialize::deserialize(deserializer).map(Some)
}

#[derive(Deserialize, ToSchema)]
pub struct UpdateProject {
    /// 1 to 80 characters after trimming.
    name: Option<String>,
    /// Runner attachment. Send `null` to detach.
    #[serde(default, deserialize_with = "double_option")]
    #[schema(value_type = Option<Uuid>)]
    runner_id: Option<Option<Uuid>>,
}

#[derive(Deserialize, ToSchema)]
pub struct DeleteProject {
    /// Must match the project's current name.
    confirm_name: String,
}

fn validate_name(raw: &str) -> Result<&str, ApiError> {
    let name = raw.trim();
    let length = name.chars().count();
    if !(1..=MAX_NAME_CHARACTERS).contains(&length) || name.contains(char::is_control) {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "project_name_invalid",
        ));
    }
    Ok(name)
}

fn not_found() -> ApiError {
    ApiError::from_status(StatusCode::NOT_FOUND)
}

fn runner_not_found() -> ApiError {
    ApiError::new(StatusCode::BAD_REQUEST, "runner_not_found")
}

/// Lists all projects accessible to the logged-in user, newest first.
#[utoipa::path(
    get,
    path = "/api/v1/projects",
    responses((status = OK, body = [Project]), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn list_projects(
    State(state): State<AppState>,
    user: CurrentUser,
) -> Result<Json<Vec<Project>>, ApiError> {
    let rows = queries::list_accessible(&state.db, user.id).await?;
    Ok(Json(rows.into_iter().map(Project::from).collect()))
}

/// Creates a project owned by the logged-in user.
#[utoipa::path(
    post,
    path = "/api/v1/projects",
    request_body = CreateProject,
    responses((status = CREATED, body = Project), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn create_project(
    State(state): State<AppState>,
    user: CurrentUser,
    Json(body): Json<CreateProject>,
) -> Result<(StatusCode, Json<Project>), ApiError> {
    let name = match body.name.as_deref() {
        Some(raw) => validate_name(raw)?.to_owned(),
        None => words::random_name(),
    };
    let gradient_seed = words::random_gradient_seed();
    let outcome = queries::create(
        &state.db,
        user.id,
        &name,
        &gradient_seed,
        body.runner_id,
        MAX_PROJECTS_PER_OWNER,
    )
    .await?;
    match outcome {
        CreateOutcome::Created(row) => Ok((StatusCode::CREATED, Json(Project::from(*row)))),
        CreateOutcome::LimitReached => {
            Err(ApiError::new(StatusCode::CONFLICT, "too_many_projects"))
        }
        CreateOutcome::RunnerNotFound => Err(runner_not_found()),
    }
}

/// Returns one project if the user has view access.
#[utoipa::path(
    get,
    path = "/api/v1/projects/{id}",
    params(("id" = Uuid, Path)),
    responses((status = OK, body = Project), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn get_project(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
) -> Result<Json<Project>, ApiError> {
    let access =
        require_project_access(&state.db, user.id, id, ProjectPermission::ViewProject).await?;
    let row = queries::find_for_user(&state.db, access.project_id, user.id)
        .await?
        .ok_or_else(not_found)?;
    Ok(Json(Project::from(row)))
}

/// Updates a project's name or runner attachment.
#[utoipa::path(
    patch,
    path = "/api/v1/projects/{id}",
    params(("id" = Uuid, Path)),
    request_body = UpdateProject,
    responses((status = OK, body = Project), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn update_project(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
    Json(body): Json<UpdateProject>,
) -> Result<Json<Project>, ApiError> {
    let access =
        require_project_access(&state.db, user.id, id, ProjectPermission::ManageProject).await?;
    let name = body.name.as_deref().map(validate_name).transpose()?;
    if name.is_none() && body.runner_id.is_none() {
        let row = queries::find_for_user(&state.db, access.project_id, user.id)
            .await?
            .ok_or_else(not_found)?;
        return Ok(Json(Project::from(row)));
    }
    match queries::update(&state.db, access.project_id, user.id, name, body.runner_id).await? {
        UpdateOutcome::Updated(row) => {
            if body.runner_id.is_some() {
                state
                    .query_runs
                    .cancel_project_except_runner(access.project_id, row.runner_id);
                state
                    .chat_turns
                    .cancel_project_except_runner(access.project_id, row.runner_id);
            }
            Ok(Json(Project::from(*row)))
        }
        UpdateOutcome::NotFound => Err(not_found()),
        UpdateOutcome::RunnerNotFound => Err(runner_not_found()),
        UpdateOutcome::RunnerInUse => {
            Err(ApiError::new(StatusCode::CONFLICT, "project_runner_in_use"))
        }
    }
}

/// Deletes a project after confirming its current name.
#[utoipa::path(
    delete,
    path = "/api/v1/projects/{id}",
    params(("id" = Uuid, Path)),
    request_body = DeleteProject,
    responses((status = NO_CONTENT), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn delete_project(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
    Json(body): Json<DeleteProject>,
) -> Result<StatusCode, ApiError> {
    let access =
        require_project_access(&state.db, user.id, id, ProjectPermission::DeleteProject).await?;
    if let Some(deleted) =
        queries::delete_with_name(&state.db, access.project_id, &body.confirm_name).await?
    {
        state.query_runs.cancel_project(access.project_id);
        state.chat_turns.cancel_project(access.project_id);
        for member_id in deleted.member_user_ids {
            state.live.publish(
                member_id,
                &ProjectAccessChangedEvent {
                    project_id: access.project_id,
                    role: None,
                },
            );
        }
        for deletion in deleted.deletions {
            state.sources.cancel(deletion.source_id);
            let bg_state = state.clone();
            state.connections.spawn(async move {
                crate::features::sources::flush_one_deletion(
                    &bg_state,
                    deletion.id,
                    deletion.runner_id,
                    deletion.source_id,
                )
                .await;
            });
        }
        for chat_deletion in deleted.chat_deletions {
            let bg_state = state.clone();
            state.connections.spawn(async move {
                crate::features::chats::flush_one_deletion(
                    &bg_state,
                    chat_deletion.id,
                    chat_deletion.runner_id,
                    chat_deletion.chat_id,
                )
                .await;
            });
        }
        return Ok(StatusCode::NO_CONTENT);
    }
    if queries::exists(&state.db, access.project_id).await? {
        Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "project_name_mismatch",
        ))
    } else {
        Err(not_found())
    }
}
