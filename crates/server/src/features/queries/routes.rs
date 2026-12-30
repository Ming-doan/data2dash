use axum::{
    Json,
    extract::{Path, Query, State, rejection::QueryRejection},
    http::StatusCode,
};
use data2dash_protocol::{
    Bytes,
    queries::{
        DEFAULT_QUERY_MAX_BYTES, DEFAULT_QUERY_MAX_ROWS, DEFAULT_QUERY_TIMEOUT_SECS,
        MAX_PARAM_COUNT, MAX_PARAM_VALUE_BYTES, MAX_QUERY_PLAN_BYTES, MAX_QUERY_SQL_BYTES,
        MAX_QUERY_TIMEOUT_SECS, MIN_QUERY_TIMEOUT_SECS, QueryPlan, RunOwner, RunParams, RunQuery,
    },
};
use uuid::Uuid;

use super::{
    queries::{self, NewQueryRun},
    runs,
    types::{ListQueryRunsQuery, QueryRun, QueryRunState, QueryRunsPage, StartQueryRun},
};
use crate::{
    error::{ApiError, ErrorBody},
    features::{
        accounts::CurrentUser,
        projects::{ProjectPermission, ProjectRole, require_project_access},
        sources::{find_source, runner_owned_and_paired},
    },
    state::AppState,
};

const DEFAULT_LIST_LIMIT: i64 = 50;
const MAX_LIST_LIMIT: i64 = 100;

fn not_found() -> ApiError {
    ApiError::from_status(StatusCode::NOT_FOUND)
}

fn enrich_run(state: &AppState, row: queries::QueryRunRow) -> QueryRun {
    let snapshot = if QueryRunState::from_db(&row.state).is_terminal() {
        None
    } else {
        state.query_runs.snapshot(row.id)
    };
    let (position, live_rows_ready) = match snapshot {
        Some((pos, ready)) => (pos, Some(ready)),
        None => (None, None),
    };
    QueryRun::from_row(row, position, live_rows_ready)
}

/// Starts a read-only SQL query run against a project data source.
#[utoipa::path(
    post,
    path = "/api/v1/projects/{project_id}/query-runs",
    params(("project_id" = Uuid, Path)),
    request_body = StartQueryRun,
    responses((status = ACCEPTED, body = QueryRun), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn start_query_run(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(project_id): Path<Uuid>,
    Json(body): Json<StartQueryRun>,
) -> Result<(StatusCode, Json<QueryRun>), ApiError> {
    let access = require_project_access(
        &state.db,
        user.id,
        project_id,
        ProjectPermission::RunQueries,
    )
    .await?;

    let timeout_secs = body.timeout_secs.unwrap_or(DEFAULT_QUERY_TIMEOUT_SECS);
    if !(MIN_QUERY_TIMEOUT_SECS..=MAX_QUERY_TIMEOUT_SECS).contains(&timeout_secs) {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "invalid_request"));
    }

    if body.sql.len() > MAX_QUERY_SQL_BYTES {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "sql_too_large"));
    }
    if body.sql.contains('\0') {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "invalid_request"));
    }

    if body.params.len() > MAX_PARAM_COUNT {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "too_many_parameters",
        ));
    }

    let mut total_param_bytes: usize = 0;
    let mut proto_values = std::collections::BTreeMap::new();
    for (name, value) in body.params {
        total_param_bytes = total_param_bytes.saturating_add(value.value_bytes());
        if total_param_bytes > MAX_PARAM_VALUE_BYTES {
            return Err(ApiError::new(StatusCode::BAD_REQUEST, "invalid_parameter"));
        }
        proto_values.insert(name, value.into_protocol());
    }

    let date_range = body
        .date_range
        .map(|dr| {
            dr.into_protocol()
                .map_err(|()| ApiError::new(StatusCode::BAD_REQUEST, "invalid_parameter"))
        })
        .transpose()?;

    let source = find_source(&state.db, access.project_id, body.source_id)
        .await?
        .ok_or_else(not_found)?;

    if !runner_owned_and_paired(&state.db, source.runner_id, access.owner_id).await? {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "runner_not_found"));
    }
    if state.runners.get(source.runner_id).is_none() {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "runner_offline",
        ));
    }

    let plan = QueryPlan::Source {
        source_id: source.id,
        kind: source.kind,
        config: source.config,
        sql: body.sql.clone(),
        params: RunParams {
            values: proto_values,
            date_range,
        },
    };
    let plan_bytes = serde_json::to_vec(&plan)
        .map_err(|_| ApiError::from_status(StatusCode::INTERNAL_SERVER_ERROR))?;
    if plan_bytes.len() > MAX_QUERY_PLAN_BYTES {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "invalid_request"));
    }

    let run_id = Uuid::now_v7();
    let reservation = state.query_runs.reserve(
        run_id,
        user.id,
        access.project_id,
        source.id,
        source.runner_id,
    )?;

    let row = queries::insert_run(
        &state.db,
        NewQueryRun {
            id: run_id,
            project_id: access.project_id,
            source_id: source.id,
            runner_id: source.runner_id,
            started_by: user.id,
            sql: &body.sql,
            timeout_secs: i32::try_from(timeout_secs).expect("timeout_secs <= 300"),
        },
    )
    .await?;

    let req = RunQuery {
        run_id,
        project_id: access.project_id,
        owner: RunOwner::User { id: user.id },
        timeout_secs,
        max_rows: DEFAULT_QUERY_MAX_ROWS,
        max_bytes: DEFAULT_QUERY_MAX_BYTES,
    };

    runs::spawn_run(
        state.clone(),
        source.runner_id,
        req,
        Bytes::from(plan_bytes),
        reservation,
    );

    Ok((
        StatusCode::ACCEPTED,
        Json(QueryRun::from_row(row, None, None)),
    ))
}

/// Lists query runs in a project, newest first, with SQL cut to 500 characters.
#[utoipa::path(
    get,
    path = "/api/v1/projects/{project_id}/query-runs",
    params(
        ("project_id" = Uuid, Path),
        ("limit" = Option<i64>, Query),
        ("before" = Option<Uuid>, Query),
        ("source_id" = Option<Uuid>, Query),
        ("mine" = Option<bool>, Query),
    ),
    responses((status = OK, body = QueryRunsPage), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn list_query_runs(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(project_id): Path<Uuid>,
    query: Result<Query<ListQueryRunsQuery>, QueryRejection>,
) -> Result<Json<QueryRunsPage>, ApiError> {
    let access = require_project_access(
        &state.db,
        user.id,
        project_id,
        ProjectPermission::RunQueries,
    )
    .await?;

    let Query(params) =
        query.map_err(|_| ApiError::new(StatusCode::BAD_REQUEST, "invalid_request"))?;
    let limit = params
        .limit
        .unwrap_or(DEFAULT_LIST_LIMIT)
        .clamp(1, MAX_LIST_LIMIT);
    let started_by = params.mine.unwrap_or(false).then_some(user.id);

    let mut rows = queries::list_runs(
        &state.db,
        access.project_id,
        params.before,
        params.source_id,
        started_by,
        limit + 1,
    )
    .await?;

    let has_more = rows.len() > limit as usize;
    if has_more {
        rows.truncate(limit as usize);
    }
    let next_before = if has_more {
        rows.last().map(|r| r.id)
    } else {
        None
    };

    let runs = rows
        .into_iter()
        .map(|row| enrich_run(&state, row))
        .collect();
    Ok(Json(QueryRunsPage { runs, next_before }))
}

/// Returns a single query run with its full SQL text.
#[utoipa::path(
    get,
    path = "/api/v1/projects/{project_id}/query-runs/{run_id}",
    params(("project_id" = Uuid, Path), ("run_id" = Uuid, Path)),
    responses((status = OK, body = QueryRun), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn get_query_run(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((project_id, run_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<QueryRun>, ApiError> {
    let access = require_project_access(
        &state.db,
        user.id,
        project_id,
        ProjectPermission::RunQueries,
    )
    .await?;
    let row = queries::find_run(&state.db, access.project_id, run_id)
        .await?
        .ok_or_else(not_found)?;
    Ok(Json(enrich_run(&state, row)))
}

/// Requests cancellation of an open query run, or returns `200` if it already finished.
#[utoipa::path(
    post,
    path = "/api/v1/projects/{project_id}/query-runs/{run_id}/cancel",
    params(("project_id" = Uuid, Path), ("run_id" = Uuid, Path)),
    responses((status = ACCEPTED, body = QueryRun), (status = OK, body = QueryRun), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn cancel_query_run(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((project_id, run_id)): Path<(Uuid, Uuid)>,
) -> Result<(StatusCode, Json<QueryRun>), ApiError> {
    let access = require_project_access(
        &state.db,
        user.id,
        project_id,
        ProjectPermission::RunQueries,
    )
    .await?;
    let row = queries::find_run(&state.db, access.project_id, run_id)
        .await?
        .ok_or_else(not_found)?;

    if access.role != ProjectRole::Owner && row.started_by != Some(user.id) {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "forbidden"));
    }

    if QueryRunState::from_db(&row.state).is_terminal() {
        return Ok((StatusCode::OK, Json(QueryRun::from_row(row, None, None))));
    }

    let was_open_in_db =
        queries::mark_cancel_requested(&state.db, access.project_id, run_id).await?;
    let cancelled_in_memory = state.query_runs.cancel_run(run_id);

    let updated = queries::find_run(&state.db, access.project_id, run_id)
        .await?
        .ok_or_else(not_found)?;
    let updated_state = QueryRunState::from_db(&updated.state);
    // Return 202 when this request initiated cancellation of an open run, even if the runner
    // finished cancelling before `find_run` completed; return 200 if it had already finished or
    // reached a non-cancel terminal state (`succeeded`/`failed`).
    let status = if !was_open_in_db
        || !cancelled_in_memory
        || matches!(
            updated_state,
            QueryRunState::Succeeded | QueryRunState::Failed
        ) {
        StatusCode::OK
    } else {
        StatusCode::ACCEPTED
    };
    Ok((status, Json(enrich_run(&state, updated))))
}
