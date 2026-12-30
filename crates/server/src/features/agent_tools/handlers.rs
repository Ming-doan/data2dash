use data2dash_protocol::{
    Failure, Handlers,
    agent_tools::{
        AgentDescribeTables, AgentDescribeTablesAnswer, AgentGetSource, AgentRecordQueryRun,
        AgentRecordQueryRunAnswer, AgentSaveQuery, AgentSaveQueryAnswer, AgentSearchColumns,
        AgentSearchColumnsAnswer, AgentSourceInfo,
    },
    queries::{
        CutReason, EndState, MAX_QUERY_SQL_BYTES, MAX_QUERY_TIMEOUT_SECS, MIN_QUERY_TIMEOUT_SECS,
    },
};
use sqlx::PgPool;
use uuid::Uuid;

use super::search;
use crate::{
    features::{
        projects::{ProjectPermission, require_project_access},
        runners::RunnerIdentity,
        saved_queries::{self, NewSavedQuery, UpsertSavedQueryOutcome},
        sources::find_source,
    },
    state::AppState,
};

const MAX_SAVED_NAME_LEN: usize = 63;
const MAX_DESCRIPTION_CHARS: usize = 2_000;
const MAX_ERROR_MESSAGE_CHARS: usize = 2_000;

/// Runner-to-server handlers scoped strictly to `identity`.
pub fn handlers(state: AppState, identity: RunnerIdentity) -> Handlers {
    let s1 = state.clone();
    let s2 = state.clone();
    let s3 = state.clone();
    let s4 = state.clone();
    let s5 = state;

    Handlers::new()
        .on(move |req: AgentSearchColumns, _| {
            let state = s1.clone();
            async move { handle_search_columns(&state, identity, req).await }
        })
        .on(move |req: AgentDescribeTables, _| {
            let state = s2.clone();
            async move { handle_describe_tables(&state, identity, req).await }
        })
        .on(move |req: AgentGetSource, _| {
            let state = s3.clone();
            async move { handle_get_source(&state, identity, req).await }
        })
        .on(move |req: AgentRecordQueryRun, _| {
            let state = s4.clone();
            async move { handle_record_query_run(&state, identity, req).await }
        })
        .on(move |req: AgentSaveQuery, _| {
            let state = s5.clone();
            async move { handle_save_query(&state, identity, req).await }
        })
}

fn db_failure(error: sqlx::Error) -> Failure {
    tracing::error!(%error, "agent_tools database query failed");
    Failure::new(Failure::INTERNAL, "database error")
}

async fn require_runner_project(
    db: &PgPool,
    identity: RunnerIdentity,
    project_id: Uuid,
) -> Result<(), Failure> {
    let owns = sqlx::query_scalar!(
        r#"SELECT EXISTS (
             SELECT FROM projects p
             JOIN runners r ON r.id = p.runner_id
             WHERE p.id = $1
               AND p.runner_id = $2
               AND r.account_id = $3
               AND r.revoked_at IS NULL
           ) AS "exists!""#,
        project_id,
        identity.runner_id,
        identity.account_id
    )
    .fetch_one(db)
    .await
    .map_err(db_failure)?;

    if !owns {
        return Err(Failure::new(
            "not_found",
            "project is not assigned to this runner",
        ));
    }
    Ok(())
}

async fn require_user_permission(
    db: &PgPool,
    user_id: Option<Uuid>,
    project_id: Uuid,
    permission: ProjectPermission,
) -> Result<(), Failure> {
    let Some(user_id) = user_id else {
        return Ok(());
    };
    require_project_access(db, user_id, project_id, permission)
        .await
        .map(|_| ())
        .map_err(|err| Failure::new(err.code().to_owned(), "user lacks query permission"))
}

async fn require_user_can_browse(
    db: &PgPool,
    user_id: Option<Uuid>,
    project_id: Uuid,
) -> Result<(), Failure> {
    require_user_permission(db, user_id, project_id, ProjectPermission::BrowseSources).await
}

async fn require_user_can_query(
    db: &PgPool,
    user_id: Option<Uuid>,
    project_id: Uuid,
) -> Result<(), Failure> {
    require_user_permission(db, user_id, project_id, ProjectPermission::RunQueries).await
}

async fn ensure_project_source(
    db: &PgPool,
    project_id: Uuid,
    source_id: Uuid,
) -> Result<(), Failure> {
    if find_source(db, project_id, source_id)
        .await
        .map_err(db_failure)?
        .is_none()
    {
        return Err(Failure::new("not_found", "source not found in project"));
    }
    Ok(())
}

async fn handle_search_columns(
    state: &AppState,
    identity: RunnerIdentity,
    req: AgentSearchColumns,
) -> Result<AgentSearchColumnsAnswer, Failure> {
    require_runner_project(&state.db, identity, req.project_id).await?;
    require_user_can_browse(&state.db, req.user_id, req.project_id).await?;
    if let Some(source_id) = req.source_id {
        ensure_project_source(&state.db, req.project_id, source_id).await?;
    }
    let (matches, truncated) = search::search_columns(
        &state.db,
        req.project_id,
        req.source_id,
        &req.query,
        req.limit,
    )
    .await
    .map_err(db_failure)?;
    Ok(AgentSearchColumnsAnswer { matches, truncated })
}

async fn handle_describe_tables(
    state: &AppState,
    identity: RunnerIdentity,
    req: AgentDescribeTables,
) -> Result<AgentDescribeTablesAnswer, Failure> {
    require_runner_project(&state.db, identity, req.project_id).await?;
    require_user_can_browse(&state.db, req.user_id, req.project_id).await?;
    if let Some(source_id) = req.source_id {
        ensure_project_source(&state.db, req.project_id, source_id).await?;
    }
    let tables = search::describe_tables(&state.db, req.project_id, req.source_id, &req.tables)
        .await
        .map_err(db_failure)?;
    Ok(AgentDescribeTablesAnswer { tables })
}

async fn handle_get_source(
    state: &AppState,
    identity: RunnerIdentity,
    req: AgentGetSource,
) -> Result<AgentSourceInfo, Failure> {
    require_runner_project(&state.db, identity, req.project_id).await?;
    require_user_can_query(&state.db, req.user_id, req.project_id).await?;
    let source = find_source(&state.db, req.project_id, req.source_id)
        .await
        .map_err(db_failure)?
        .ok_or_else(|| Failure::new("not_found", "source not found in project"))?;
    if source.runner_id != identity.runner_id {
        return Err(Failure::new(
            "not_found",
            "source does not belong to this runner",
        ));
    }
    Ok(AgentSourceInfo {
        source_id: source.id,
        name: source.name,
        kind: source.kind,
        config: source.config,
    })
}

async fn handle_record_query_run(
    state: &AppState,
    identity: RunnerIdentity,
    req: AgentRecordQueryRun,
) -> Result<AgentRecordQueryRunAnswer, Failure> {
    require_runner_project(&state.db, identity, req.project_id).await?;
    require_user_can_query(&state.db, req.started_by, req.project_id).await?;
    ensure_project_source(&state.db, req.project_id, req.source_id).await?;

    if req.sql.len() > MAX_QUERY_SQL_BYTES {
        return Err(Failure::new("sql_too_large", "SQL query exceeds 64 KiB"));
    }
    if req.sql.contains('\0') {
        return Err(Failure::new("invalid_request", "SQL contains NUL bytes"));
    }
    if !(MIN_QUERY_TIMEOUT_SECS..=MAX_QUERY_TIMEOUT_SECS).contains(&req.timeout_secs) {
        return Err(Failure::new("invalid_request", "timeout_secs out of range"));
    }

    let state_str = match req.state {
        EndState::Succeeded => "succeeded",
        EndState::Failed => "failed",
        EndState::Cancelled => "cancelled",
    };
    let cut_str = req.cut.map(|c| match c {
        CutReason::Rows => "rows",
        CutReason::Bytes => "bytes",
    });
    let parameters =
        serde_json::to_value(&req.parameters).unwrap_or_else(|_| serde_json::json!([]));
    let row_count = i64::try_from(req.row_count).unwrap_or(i64::MAX);
    let byte_count = i64::try_from(req.byte_count).unwrap_or(i64::MAX);
    let elapsed_ms = i64::try_from(req.elapsed_ms).unwrap_or(i64::MAX);
    let timeout_secs = i32::try_from(req.timeout_secs).expect("timeout_secs <= 300");

    let (error_code, error_message, error_line, error_column) = match req.error {
        Some(err) => {
            let truncated: String = err.message.chars().take(MAX_ERROR_MESSAGE_CHARS).collect();
            let (line, col) = match err.position {
                Some(pos) => (i32::try_from(pos.line).ok(), i32::try_from(pos.column).ok()),
                None => (None, None),
            };
            (Some(err.code), Some(truncated), line, col)
        }
        None => (None, None, None, None),
    };

    let res = sqlx::query!(
        "INSERT INTO query_runs (
             id, project_id, source_id, runner_id, started_by, sql, parameters, state,
             row_count, byte_count, cut, error_code, error_message, error_line, error_column,
             timeout_secs, elapsed_ms, started_at, finished_at
         )
         VALUES (
             $1, $2, $3, $4, $5, $6, $7, $8,
             $9, $10, $11, $12, $13, $14, $15,
             $16, $17, now(), now()
         )
         ON CONFLICT (id) DO NOTHING",
        req.run_id,
        req.project_id,
        req.source_id,
        identity.runner_id,
        req.started_by,
        req.sql,
        parameters,
        state_str,
        row_count,
        byte_count,
        cut_str,
        error_code,
        error_message,
        error_line,
        error_column,
        timeout_secs,
        elapsed_ms
    )
    .execute(&state.db)
    .await
    .map_err(db_failure)?;

    Ok(AgentRecordQueryRunAnswer {
        recorded: res.rows_affected() == 1,
    })
}

fn is_valid_query_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    if bytes.is_empty() || bytes.len() > MAX_SAVED_NAME_LEN {
        return false;
    }
    (bytes[0].is_ascii_alphabetic() || bytes[0] == b'_')
        && bytes[1..]
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'_')
}

async fn handle_save_query(
    state: &AppState,
    identity: RunnerIdentity,
    req: AgentSaveQuery,
) -> Result<AgentSaveQueryAnswer, Failure> {
    require_runner_project(&state.db, identity, req.project_id).await?;
    require_user_can_query(&state.db, req.user_id, req.project_id).await?;
    ensure_project_source(&state.db, req.project_id, req.source_id).await?;

    let name = req.name.trim();
    if !is_valid_query_name(name) {
        return Err(Failure::new(
            "saved_query_name_invalid",
            "saved query name must match ^[A-Za-z_][A-Za-z0-9_]{0,62}$",
        ));
    }
    if req.sql.len() > MAX_QUERY_SQL_BYTES {
        return Err(Failure::new("sql_too_large", "SQL query exceeds 64 KiB"));
    }
    if req.sql.contains('\0') || req.sql.trim().is_empty() {
        return Err(Failure::new(
            "invalid_request",
            "SQL query must be non-empty and must not contain NUL bytes",
        ));
    }

    let description = match req.description {
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                None
            } else if trimmed.chars().count() > MAX_DESCRIPTION_CHARS
                || trimmed
                    .chars()
                    .any(|ch| ch.is_control() && ch != '\n' && ch != '\r' && ch != '\t')
            {
                return Err(Failure::new(
                    "description_too_long",
                    "description exceeds 2,000 characters or contains control characters",
                ));
            } else {
                Some(trimmed.to_owned())
            }
        }
        None => None,
    };

    let row = match saved_queries::upsert_sql_query(
        &state.db,
        NewSavedQuery {
            id: Uuid::now_v7(),
            project_id: req.project_id,
            source_id: Some(req.source_id),
            name,
            sql: &req.sql,
            description: description.as_deref(),
            created_by: req.user_id,
        },
    )
    .await
    .map_err(db_failure)?
    {
        UpsertSavedQueryOutcome::Upserted(row) => row,
        UpsertSavedQueryOutcome::SourceNotFound => {
            return Err(Failure::new("not_found", "source not found in project"));
        }
    };

    let mut last_run_ok = row.last_run_ok;
    if let Some(run_id) = req.last_run_id
        && let Some(updated) = saved_queries::mark_run_result(
            &state.db,
            req.project_id,
            row.id,
            Some(run_id),
            req.last_run_ok,
        )
        .await
        .map_err(db_failure)?
    {
        last_run_ok = updated.last_run_ok;
    }

    Ok(AgentSaveQueryAnswer {
        saved_query_id: row.id,
        name: row.name,
        last_run_ok,
    })
}
