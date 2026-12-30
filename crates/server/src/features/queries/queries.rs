use serde_json::Value;
use sqlx::PgPool;
use time::OffsetDateTime;
use uuid::Uuid;

use super::types::{MAX_ERROR_MESSAGE_CHARS, ParameterInfoDto, QueryRunState, truncate_chars};

pub struct QueryRunRow {
    pub id: Uuid,
    pub project_id: Uuid,
    pub source_id: Option<Uuid>,
    pub runner_id: Option<Uuid>,
    pub started_by: Option<Uuid>,
    pub started_by_name: Option<String>,
    pub sql: String,
    pub parameters: Value,
    pub state: String,
    pub row_count: i64,
    pub byte_count: i64,
    pub cut: Option<String>,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
    pub error_line: Option<i32>,
    pub error_column: Option<i32>,
    pub timeout_secs: i32,
    pub elapsed_ms: Option<i64>,
    pub created_at: OffsetDateTime,
    pub cancel_requested_at: Option<OffsetDateTime>,
    pub started_at: Option<OffsetDateTime>,
    pub finished_at: Option<OffsetDateTime>,
}

pub struct NewQueryRun<'a> {
    pub id: Uuid,
    pub project_id: Uuid,
    pub source_id: Uuid,
    pub runner_id: Uuid,
    pub started_by: Uuid,
    pub sql: &'a str,
    pub timeout_secs: i32,
}

pub struct FinishQueryRun<'a> {
    pub id: Uuid,
    pub project_id: Uuid,
    pub state: QueryRunState,
    pub row_count: u64,
    pub byte_count: u64,
    pub cut: Option<&'a str>,
    pub parameters: &'a [ParameterInfoDto],
    pub error_code: Option<&'a str>,
    pub error_message: Option<&'a str>,
    pub error_line: Option<i32>,
    pub error_column: Option<i32>,
    pub elapsed_ms: Option<u64>,
}

pub async fn insert_run(db: &PgPool, input: NewQueryRun<'_>) -> Result<QueryRunRow, sqlx::Error> {
    let inserted = sqlx::query!(
        "INSERT INTO query_runs (
             id, project_id, source_id, runner_id, started_by, sql, state, timeout_secs
         )
         VALUES ($1, $2, $3, $4, $5, $6, 'waiting', $7)
         RETURNING id, project_id, source_id, runner_id, started_by, sql, parameters, state,
                   row_count, byte_count, cut, error_code, error_message, error_line, error_column,
                   timeout_secs, elapsed_ms, created_at, cancel_requested_at, started_at,
                   finished_at",
        input.id,
        input.project_id,
        input.source_id,
        input.runner_id,
        input.started_by,
        input.sql,
        input.timeout_secs
    )
    .fetch_one(db)
    .await?;

    let started_by_name = sqlx::query_scalar!(
        "SELECT display_name FROM users WHERE id = $1",
        input.started_by
    )
    .fetch_optional(db)
    .await?
    .flatten();

    Ok(QueryRunRow {
        id: inserted.id,
        project_id: inserted.project_id,
        source_id: inserted.source_id,
        runner_id: inserted.runner_id,
        started_by: inserted.started_by,
        started_by_name,
        sql: inserted.sql,
        parameters: inserted.parameters,
        state: inserted.state,
        row_count: inserted.row_count,
        byte_count: inserted.byte_count,
        cut: inserted.cut,
        error_code: inserted.error_code,
        error_message: inserted.error_message,
        error_line: inserted.error_line,
        error_column: inserted.error_column,
        timeout_secs: inserted.timeout_secs,
        elapsed_ms: inserted.elapsed_ms,
        created_at: inserted.created_at,
        cancel_requested_at: inserted.cancel_requested_at,
        started_at: inserted.started_at,
        finished_at: inserted.finished_at,
    })
}

pub async fn mark_run_running(db: &PgPool, run_id: Uuid) -> Result<bool, sqlx::Error> {
    let result = sqlx::query!(
        "UPDATE query_runs
         SET state = 'running',
             started_at = COALESCE(started_at, now())
         WHERE id = $1 AND state = 'waiting'",
        run_id
    )
    .execute(db)
    .await?;
    Ok(result.rows_affected() == 1)
}

pub async fn mark_cancel_requested(
    db: &PgPool,
    project_id: Uuid,
    run_id: Uuid,
) -> Result<bool, sqlx::Error> {
    let result = sqlx::query!(
        "UPDATE query_runs
         SET cancel_requested_at = COALESCE(cancel_requested_at, now())
         WHERE id = $1 AND project_id = $2 AND state IN ('waiting', 'running')",
        run_id,
        project_id
    )
    .execute(db)
    .await?;
    Ok(result.rows_affected() == 1)
}

/// Transitions an open query run to a terminal state exactly once.
///
/// Returns `true` when this call performed the terminal transition.
pub async fn finish_run(db: &PgPool, input: FinishQueryRun<'_>) -> Result<bool, sqlx::Error> {
    debug_assert!(input.state.is_terminal());
    let parameters =
        serde_json::to_value(input.parameters).unwrap_or_else(|_| Value::Array(vec![]));
    let row_count = i64::try_from(input.row_count).unwrap_or(i64::MAX);
    let byte_count = i64::try_from(input.byte_count).unwrap_or(i64::MAX);
    let elapsed_ms = input
        .elapsed_ms
        .map(|ms| i64::try_from(ms).unwrap_or(i64::MAX));
    let error_message = input
        .error_message
        .map(|msg| truncate_chars(msg, MAX_ERROR_MESSAGE_CHARS));

    let result = sqlx::query!(
        "UPDATE query_runs
         SET state = $2,
             row_count = $3,
             byte_count = $4,
             cut = $5,
             parameters = $6,
             error_code = $7,
             error_message = $8,
             error_line = $9,
             error_column = $10,
             elapsed_ms = $11,
             finished_at = now()
         WHERE id = $1 AND state IN ('waiting', 'running')",
        input.id,
        input.state.as_str(),
        row_count,
        byte_count,
        input.cut,
        parameters,
        input.error_code,
        error_message,
        input.error_line,
        input.error_column,
        elapsed_ms
    )
    .execute(db)
    .await?;

    let transitioned = result.rows_affected() == 1;
    if transitioned {
        trim_project_runs(db, input.project_id).await?;
    }
    Ok(transitioned)
}

pub async fn find_run(
    db: &PgPool,
    project_id: Uuid,
    run_id: Uuid,
) -> Result<Option<QueryRunRow>, sqlx::Error> {
    sqlx::query_as!(
        QueryRunRow,
        "SELECT qr.id, qr.project_id, qr.source_id, qr.runner_id, qr.started_by,
                u.display_name AS started_by_name,
                qr.sql, qr.parameters, qr.state, qr.row_count, qr.byte_count, qr.cut,
                qr.error_code, qr.error_message, qr.error_line, qr.error_column,
                qr.timeout_secs, qr.elapsed_ms, qr.created_at, qr.cancel_requested_at,
                qr.started_at, qr.finished_at
         FROM query_runs qr
         LEFT JOIN users u ON u.id = qr.started_by
         WHERE qr.id = $1 AND qr.project_id = $2",
        run_id,
        project_id
    )
    .fetch_optional(db)
    .await
}

pub async fn list_runs(
    db: &PgPool,
    project_id: Uuid,
    before: Option<Uuid>,
    source_id: Option<Uuid>,
    started_by: Option<Uuid>,
    limit: i64,
) -> Result<Vec<QueryRunRow>, sqlx::Error> {
    sqlx::query_as!(
        QueryRunRow,
        r#"SELECT qr.id, qr.project_id, qr.source_id, qr.runner_id, qr.started_by,
                  u.display_name AS started_by_name,
                  LEFT(qr.sql, 500) AS "sql!",
                  qr.parameters, qr.state, qr.row_count, qr.byte_count, qr.cut,
                  qr.error_code, qr.error_message, qr.error_line, qr.error_column,
                  qr.timeout_secs, qr.elapsed_ms, qr.created_at, qr.cancel_requested_at,
                  qr.started_at, qr.finished_at
           FROM query_runs qr
           LEFT JOIN users u ON u.id = qr.started_by
           WHERE qr.project_id = $1
             AND ($2::uuid IS NULL OR qr.id < $2)
             AND ($3::uuid IS NULL OR qr.source_id = $3)
             AND ($4::uuid IS NULL OR qr.started_by = $4)
           ORDER BY qr.id DESC
           LIMIT $5"#,
        project_id,
        before,
        source_id,
        started_by,
        limit
    )
    .fetch_all(db)
    .await
}

/// Keeps at most the newest 1,000 runs per project and none older than 30 days.
pub async fn trim_project_runs(db: &PgPool, project_id: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "DELETE FROM query_runs
         WHERE project_id = $1
           AND finished_at IS NOT NULL
           AND (
               created_at < now() - interval '30 days'
               OR id NOT IN (
                   SELECT id
                   FROM query_runs
                   WHERE project_id = $1
                   ORDER BY id DESC
                   LIMIT 1000
               )
           )",
        project_id
    )
    .execute(db)
    .await?;
    Ok(())
}

/// Marks any query runs left open from a previous server process as failed with `server_restarted`.
pub async fn fail_interrupted_runs(db: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE query_runs
         SET state = 'failed',
             error_code = 'server_restarted',
             error_message = 'The server restarted while the query was open.',
             finished_at = now()
         WHERE state IN ('waiting', 'running')"
    )
    .execute(db)
    .await?;
    Ok(())
}
