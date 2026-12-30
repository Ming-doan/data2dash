use sqlx::PgPool;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::features::sources::find_source;

const UNIQUE_PROJECT_NAME_CONSTRAINT: &str = "saved_queries_project_id_name_key";

pub struct SavedQueryRow {
    pub id: Uuid,
    pub project_id: Uuid,
    pub source_id: Option<Uuid>,
    pub name: String,
    pub sql: String,
    pub description: Option<String>,
    pub last_run_id: Option<Uuid>,
    pub last_run_ok: bool,
    pub created_by: Option<Uuid>,
    pub created_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,
}

pub struct NewSavedQuery<'a> {
    pub id: Uuid,
    pub project_id: Uuid,
    pub source_id: Option<Uuid>,
    pub name: &'a str,
    pub sql: &'a str,
    pub description: Option<&'a str>,
    pub created_by: Option<Uuid>,
}

pub struct UpdateSavedQueryFields<'a> {
    pub source_id: Option<Option<Uuid>>,
    pub name: Option<&'a str>,
    pub sql: Option<&'a str>,
    pub description: Option<Option<&'a str>>,
}

pub enum CreateSavedQueryOutcome {
    Created(SavedQueryRow),
    NameTaken,
    SourceNotFound,
}

pub enum UpsertSavedQueryOutcome {
    Upserted(SavedQueryRow),
    SourceNotFound,
}

pub enum UpdateSavedQueryOutcome {
    Updated(SavedQueryRow),
    NotFound,
    NameTaken,
    SourceNotFound,
}

fn is_unique_violation(error: &sqlx::Error, constraint: &str) -> bool {
    match error {
        sqlx::Error::Database(db_err) => db_err.constraint() == Some(constraint),
        _ => false,
    }
}

fn is_foreign_key_violation(error: &sqlx::Error) -> bool {
    match error {
        sqlx::Error::Database(db_err) => db_err.code().as_deref() == Some("23503"),
        _ => false,
    }
}

pub async fn list_saved_queries(
    db: &PgPool,
    project_id: Uuid,
    source_id: Option<Uuid>,
) -> Result<Vec<SavedQueryRow>, sqlx::Error> {
    sqlx::query_as!(
        SavedQueryRow,
        "SELECT id, project_id, source_id, name, sql, description,
                last_run_id, last_run_ok, created_by, created_at, updated_at
         FROM saved_queries
         WHERE project_id = $1
           AND ($2::uuid IS NULL OR source_id = $2)
         ORDER BY updated_at DESC, id DESC",
        project_id,
        source_id
    )
    .fetch_all(db)
    .await
}

pub async fn get_by_id(
    db: &PgPool,
    project_id: Uuid,
    query_id: Uuid,
) -> Result<Option<SavedQueryRow>, sqlx::Error> {
    sqlx::query_as!(
        SavedQueryRow,
        "SELECT id, project_id, source_id, name, sql, description,
                last_run_id, last_run_ok, created_by, created_at, updated_at
         FROM saved_queries
         WHERE id = $1 AND project_id = $2",
        query_id,
        project_id
    )
    .fetch_optional(db)
    .await
}

pub async fn get_by_name(
    db: &PgPool,
    project_id: Uuid,
    name: &str,
) -> Result<Option<SavedQueryRow>, sqlx::Error> {
    sqlx::query_as!(
        SavedQueryRow,
        "SELECT id, project_id, source_id, name, sql, description,
                last_run_id, last_run_ok, created_by, created_at, updated_at
         FROM saved_queries
         WHERE project_id = $1 AND name = $2",
        project_id,
        name
    )
    .fetch_optional(db)
    .await
}

pub async fn create_saved_query(
    db: &PgPool,
    input: NewSavedQuery<'_>,
) -> Result<CreateSavedQueryOutcome, sqlx::Error> {
    let result = sqlx::query_as!(
        SavedQueryRow,
        "INSERT INTO saved_queries (
             id, project_id, source_id, name, sql, description, created_by
         )
         SELECT $1, $2, $3, $4, $5, $6, $7
         WHERE (
             $3::uuid IS NULL
             OR EXISTS (SELECT 1 FROM sources WHERE id = $3 AND project_id = $2)
         )
         RETURNING id, project_id, source_id, name, sql, description,
                   last_run_id, last_run_ok, created_by, created_at, updated_at",
        input.id,
        input.project_id,
        input.source_id,
        input.name,
        input.sql,
        input.description,
        input.created_by
    )
    .fetch_optional(db)
    .await;

    match result {
        Ok(Some(row)) => Ok(CreateSavedQueryOutcome::Created(row)),
        Ok(None) => Ok(CreateSavedQueryOutcome::SourceNotFound),
        Err(err) if is_unique_violation(&err, UNIQUE_PROJECT_NAME_CONSTRAINT) => {
            Ok(CreateSavedQueryOutcome::NameTaken)
        }
        Err(err) if is_foreign_key_violation(&err) => Ok(CreateSavedQueryOutcome::SourceNotFound),
        Err(err) => Err(err),
    }
}

pub async fn upsert_sql_query(
    db: &PgPool,
    input: NewSavedQuery<'_>,
) -> Result<UpsertSavedQueryOutcome, sqlx::Error> {
    let result = sqlx::query_as!(
        SavedQueryRow,
        "INSERT INTO saved_queries (
             id, project_id, source_id, name, sql, description, created_by
         )
         SELECT $1, $2, $3, $4, $5, $6, $7
         WHERE (
             $3::uuid IS NULL
             OR EXISTS (SELECT 1 FROM sources WHERE id = $3 AND project_id = $2)
         )
         ON CONFLICT (project_id, name) DO UPDATE
         SET source_id = EXCLUDED.source_id,
             sql = EXCLUDED.sql,
             description = COALESCE(EXCLUDED.description, saved_queries.description),
             last_run_id = CASE
                 WHEN EXCLUDED.sql IS DISTINCT FROM saved_queries.sql
                   OR EXCLUDED.source_id IS DISTINCT FROM saved_queries.source_id
                 THEN NULL
                 ELSE saved_queries.last_run_id
             END,
             last_run_ok = CASE
                 WHEN EXCLUDED.sql IS DISTINCT FROM saved_queries.sql
                   OR EXCLUDED.source_id IS DISTINCT FROM saved_queries.source_id
                 THEN false
                 ELSE saved_queries.last_run_ok
             END,
             updated_at = now()
         RETURNING id, project_id, source_id, name, sql, description,
                   last_run_id, last_run_ok, created_by, created_at, updated_at",
        input.id,
        input.project_id,
        input.source_id,
        input.name,
        input.sql,
        input.description,
        input.created_by
    )
    .fetch_optional(db)
    .await;

    match result {
        Ok(Some(row)) => Ok(UpsertSavedQueryOutcome::Upserted(row)),
        Ok(None) => Ok(UpsertSavedQueryOutcome::SourceNotFound),
        Err(err) if is_foreign_key_violation(&err) => Ok(UpsertSavedQueryOutcome::SourceNotFound),
        Err(err) => Err(err),
    }
}

pub async fn update_saved_query(
    db: &PgPool,
    project_id: Uuid,
    query_id: Uuid,
    fields: UpdateSavedQueryFields<'_>,
) -> Result<UpdateSavedQueryOutcome, sqlx::Error> {
    let set_source_id = fields.source_id.is_some();
    let new_source_id = fields.source_id.flatten();
    let set_description = fields.description.is_some();
    let new_description = fields.description.flatten();

    if let Some(sid) = new_source_id
        && find_source(db, project_id, sid).await?.is_none()
    {
        return Ok(UpdateSavedQueryOutcome::SourceNotFound);
    }

    let result = sqlx::query_as!(
        SavedQueryRow,
        "UPDATE saved_queries
         SET source_id = CASE WHEN $3 THEN $4 ELSE source_id END,
             name = COALESCE($5, name),
             sql = COALESCE($6, sql),
             description = CASE WHEN $7 THEN $8 ELSE description END,
             last_run_id = CASE
                 WHEN ($6::text IS NOT NULL AND $6 IS DISTINCT FROM sql)
                   OR ($3 AND $4 IS DISTINCT FROM source_id)
                 THEN NULL
                 ELSE last_run_id
             END,
             last_run_ok = CASE
                 WHEN ($6::text IS NOT NULL AND $6 IS DISTINCT FROM sql)
                   OR ($3 AND $4 IS DISTINCT FROM source_id)
                 THEN false
                 ELSE last_run_ok
             END,
             updated_at = now()
         WHERE id = $1
           AND project_id = $2
           AND (
               NOT $3
               OR $4::uuid IS NULL
               OR EXISTS (SELECT 1 FROM sources WHERE id = $4 AND project_id = $2)
           )
         RETURNING id, project_id, source_id, name, sql, description,
                   last_run_id, last_run_ok, created_by, created_at, updated_at",
        query_id,
        project_id,
        set_source_id,
        new_source_id,
        fields.name,
        fields.sql,
        set_description,
        new_description
    )
    .fetch_optional(db)
    .await;

    match result {
        Ok(Some(row)) => Ok(UpdateSavedQueryOutcome::Updated(row)),
        Ok(None) => Ok(UpdateSavedQueryOutcome::NotFound),
        Err(err) if is_unique_violation(&err, UNIQUE_PROJECT_NAME_CONSTRAINT) => {
            Ok(UpdateSavedQueryOutcome::NameTaken)
        }
        Err(err) if is_foreign_key_violation(&err) => Ok(UpdateSavedQueryOutcome::SourceNotFound),
        Err(err) => Err(err),
    }
}

pub async fn delete_saved_query(
    db: &PgPool,
    project_id: Uuid,
    query_id: Uuid,
) -> Result<bool, sqlx::Error> {
    let result = sqlx::query!(
        "DELETE FROM saved_queries WHERE id = $1 AND project_id = $2",
        query_id,
        project_id
    )
    .execute(db)
    .await?;
    Ok(result.rows_affected() == 1)
}

pub async fn mark_run_result(
    db: &PgPool,
    project_id: Uuid,
    query_id: Uuid,
    run_id: Option<Uuid>,
    ok: bool,
) -> Result<Option<SavedQueryRow>, sqlx::Error> {
    match run_id {
        Some(run_id) => {
            sqlx::query_as!(
                SavedQueryRow,
                "UPDATE saved_queries sq
                 SET last_run_id = qr.id,
                     last_run_ok = $4,
                     updated_at = now()
                 FROM query_runs qr
                 WHERE sq.id = $1
                   AND sq.project_id = $2
                   AND qr.id = $3
                   AND qr.project_id = $2
                 RETURNING sq.id, sq.project_id, sq.source_id, sq.name, sq.sql, sq.description,
                           sq.last_run_id, sq.last_run_ok, sq.created_by, sq.created_at,
                           sq.updated_at",
                query_id,
                project_id,
                run_id,
                ok
            )
            .fetch_optional(db)
            .await
        }
        None => {
            sqlx::query_as!(
                SavedQueryRow,
                "UPDATE saved_queries
                 SET last_run_id = NULL,
                     last_run_ok = $3,
                     updated_at = now()
                 WHERE id = $1 AND project_id = $2
                 RETURNING id, project_id, source_id, name, sql, description,
                           last_run_id, last_run_ok, created_by, created_at, updated_at",
                query_id,
                project_id,
                ok
            )
            .fetch_optional(db)
            .await
        }
    }
}
