use sqlx::PgPool;
use time::OffsetDateTime;
use uuid::Uuid;

use super::access::{ProjectAccess, ProjectRole};

pub struct ProjectRow {
    pub id: Uuid,
    pub name: String,
    pub gradient_seed: String,
    pub runner_id: Option<Uuid>,
    pub created_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,
}

pub async fn list_accessible(db: &PgPool, user_id: Uuid) -> Result<Vec<ProjectRow>, sqlx::Error> {
    sqlx::query_as!(
        ProjectRow,
        "SELECT id, name, gradient_seed, runner_id, created_at, updated_at
         FROM projects
         WHERE owner_id = $1
         ORDER BY created_at DESC, id DESC",
        user_id
    )
    .fetch_all(db)
    .await
}

pub async fn project_access(
    db: &PgPool,
    user_id: Uuid,
    project_id: Uuid,
) -> Result<Option<ProjectAccess>, sqlx::Error> {
    let row = sqlx::query!(
        "SELECT id, owner_id FROM projects WHERE id = $1 AND owner_id = $2",
        project_id,
        user_id
    )
    .fetch_optional(db)
    .await?;
    Ok(row.map(|row| ProjectAccess {
        project_id: row.id,
        owner_id: row.owner_id,
        role: ProjectRole::Owner,
    }))
}

pub async fn find(db: &PgPool, project_id: Uuid) -> Result<Option<ProjectRow>, sqlx::Error> {
    sqlx::query_as!(
        ProjectRow,
        "SELECT id, name, gradient_seed, runner_id, created_at, updated_at
         FROM projects
         WHERE id = $1",
        project_id
    )
    .fetch_optional(db)
    .await
}

/// Inserts a new project unless `owner_id` already has `max` projects.
pub async fn create(
    db: &PgPool,
    owner_id: Uuid,
    name: &str,
    gradient_seed: &str,
    max: i64,
) -> Result<Option<ProjectRow>, sqlx::Error> {
    sqlx::query_as!(
        ProjectRow,
        "INSERT INTO projects (id, owner_id, name, gradient_seed)
         SELECT $1, $2, $3, $4
         WHERE (SELECT count(*) FROM projects WHERE owner_id = $2) < $5
         RETURNING id, name, gradient_seed, runner_id, created_at, updated_at",
        Uuid::now_v7(),
        owner_id,
        name,
        gradient_seed,
        max
    )
    .fetch_optional(db)
    .await
}

pub async fn update(
    db: &PgPool,
    project_id: Uuid,
    name: Option<&str>,
    runner_id: Option<Option<Uuid>>,
) -> Result<Option<ProjectRow>, sqlx::Error> {
    let set_runner = runner_id.is_some();
    let runner_value = runner_id.flatten();
    sqlx::query_as!(
        ProjectRow,
        "UPDATE projects
         SET name = COALESCE($2, name),
             runner_id = CASE WHEN $3 THEN $4 ELSE runner_id END,
             updated_at = now()
         WHERE id = $1
         RETURNING id, name, gradient_seed, runner_id, created_at, updated_at",
        project_id,
        name,
        set_runner,
        runner_value
    )
    .fetch_optional(db)
    .await
}

pub async fn delete_with_name(
    db: &PgPool,
    project_id: Uuid,
    confirm_name: &str,
) -> Result<bool, sqlx::Error> {
    let deleted = sqlx::query!(
        "DELETE FROM projects WHERE id = $1 AND name = $2 RETURNING id",
        project_id,
        confirm_name
    )
    .fetch_optional(db)
    .await?;
    Ok(deleted.is_some())
}

pub async fn exists(db: &PgPool, project_id: Uuid) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT FROM projects WHERE id = $1) AS "exists!""#,
        project_id
    )
    .fetch_one(db)
    .await
}
