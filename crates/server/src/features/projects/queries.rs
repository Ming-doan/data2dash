use sqlx::PgPool;
use time::OffsetDateTime;
use uuid::Uuid;

use super::access::{ProjectAccess, ProjectRole};

pub struct ProjectRow {
    pub id: Uuid,
    pub name: String,
    pub gradient_seed: String,
    pub runner_id: Option<Uuid>,
    pub role: String,
    pub owner_name: Option<String>,
    pub member_count: i64,
    pub created_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,
}

pub struct SharedProjectRow {
    pub id: Uuid,
    pub name: String,
    pub member_count: i64,
}

pub async fn list_accessible(db: &PgPool, user_id: Uuid) -> Result<Vec<ProjectRow>, sqlx::Error> {
    sqlx::query_as!(
        ProjectRow,
        r#"SELECT p.id, p.name, p.gradient_seed, p.runner_id,
                  pm.role,
                  owner.display_name AS owner_name,
                  (SELECT count(*) FROM project_members m WHERE m.project_id = p.id) AS "member_count!",
                  p.created_at, p.updated_at
           FROM project_members pm
           JOIN projects p ON p.id = pm.project_id
           JOIN users owner ON owner.id = p.owner_id
           WHERE pm.user_id = $1
           ORDER BY p.created_at DESC, p.id DESC"#,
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
        "SELECT p.id, p.owner_id, pm.role
         FROM project_members pm
         JOIN projects p ON p.id = pm.project_id
         WHERE pm.project_id = $1 AND pm.user_id = $2",
        project_id,
        user_id
    )
    .fetch_optional(db)
    .await?;
    Ok(row.and_then(|row| {
        ProjectRole::from_db(&row.role).map(|role| ProjectAccess {
            project_id: row.id,
            owner_id: row.owner_id,
            role,
        })
    }))
}

pub async fn member_roles_for_users(
    db: &PgPool,
    project_id: Uuid,
    user_ids: &[Uuid],
) -> Result<Vec<(Uuid, ProjectRole)>, sqlx::Error> {
    let rows = sqlx::query!(
        "SELECT user_id, role
         FROM project_members
         WHERE project_id = $1 AND user_id = ANY($2)",
        project_id,
        user_ids
    )
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|row| ProjectRole::from_db(&row.role).map(|role| (row.user_id, role)))
        .collect())
}

pub async fn find_for_user(
    db: &PgPool,
    project_id: Uuid,
    user_id: Uuid,
) -> Result<Option<ProjectRow>, sqlx::Error> {
    sqlx::query_as!(
        ProjectRow,
        r#"SELECT p.id, p.name, p.gradient_seed, p.runner_id,
                  pm.role,
                  owner.display_name AS owner_name,
                  (SELECT count(*) FROM project_members m WHERE m.project_id = p.id) AS "member_count!",
                  p.created_at, p.updated_at
           FROM project_members pm
           JOIN projects p ON p.id = pm.project_id
           JOIN users owner ON owner.id = p.owner_id
           WHERE p.id = $1 AND pm.user_id = $2"#,
        project_id,
        user_id
    )
    .fetch_optional(db)
    .await
}

/// Inserts a new project and its owner membership unless `owner_id` already has `max` projects.
pub async fn create(
    db: &PgPool,
    owner_id: Uuid,
    name: &str,
    gradient_seed: &str,
    max: i64,
) -> Result<Option<ProjectRow>, sqlx::Error> {
    let mut tx = db.begin().await?;
    // Serialize project creation per owner so the project cap holds under concurrency.
    sqlx::query!("SELECT id FROM users WHERE id = $1 FOR UPDATE", owner_id)
        .fetch_one(&mut *tx)
        .await?;

    let project_id = Uuid::now_v7();
    let created = sqlx::query!(
        "INSERT INTO projects (id, owner_id, name, gradient_seed)
         SELECT $1, $2, $3, $4
         WHERE (SELECT count(*) FROM projects WHERE owner_id = $2) < $5
         RETURNING id, name, gradient_seed, runner_id, created_at, updated_at",
        project_id,
        owner_id,
        name,
        gradient_seed,
        max
    )
    .fetch_optional(&mut *tx)
    .await?;

    let Some(project) = created else {
        return Ok(None);
    };

    sqlx::query!(
        "INSERT INTO project_members (id, project_id, user_id, role, created_at, updated_at)
         VALUES ($1, $2, $3, 'owner', $4, $4)",
        Uuid::now_v7(),
        project.id,
        owner_id,
        project.created_at
    )
    .execute(&mut *tx)
    .await?;

    let owner_name = sqlx::query_scalar!("SELECT display_name FROM users WHERE id = $1", owner_id)
        .fetch_one(&mut *tx)
        .await?;

    tx.commit().await?;

    Ok(Some(ProjectRow {
        id: project.id,
        name: project.name,
        gradient_seed: project.gradient_seed,
        runner_id: project.runner_id,
        role: ProjectRole::Owner.as_str().to_owned(),
        owner_name,
        member_count: 1,
        created_at: project.created_at,
        updated_at: project.updated_at,
    }))
}

pub async fn update(
    db: &PgPool,
    project_id: Uuid,
    user_id: Uuid,
    name: Option<&str>,
    runner_id: Option<Option<Uuid>>,
) -> Result<Option<ProjectRow>, sqlx::Error> {
    let set_runner = runner_id.is_some();
    let runner_value = runner_id.flatten();
    let updated = sqlx::query_scalar!(
        "UPDATE projects
         SET name = COALESCE($2, name),
             runner_id = CASE WHEN $3 THEN $4 ELSE runner_id END,
             updated_at = now()
         WHERE id = $1
         RETURNING id",
        project_id,
        name,
        set_runner,
        runner_value
    )
    .fetch_optional(db)
    .await?;
    if updated.is_none() {
        return Ok(None);
    }
    find_for_user(db, project_id, user_id).await
}

pub struct PendingSecretDeletion {
    pub id: Uuid,
    pub runner_id: Uuid,
    pub source_id: Uuid,
}

pub struct DeletedProject {
    pub deletions: Vec<PendingSecretDeletion>,
    pub member_user_ids: Vec<Uuid>,
}

pub async fn delete_with_name(
    db: &PgPool,
    project_id: Uuid,
    confirm_name: &str,
) -> Result<Option<DeletedProject>, sqlx::Error> {
    let mut tx = db.begin().await?;
    let locked = sqlx::query!(
        "SELECT id FROM projects WHERE id = $1 AND name = $2 FOR UPDATE",
        project_id,
        confirm_name
    )
    .fetch_optional(&mut *tx)
    .await?;
    if locked.is_none() {
        return Ok(None);
    }

    let member_user_ids = sqlx::query_scalar!(
        "SELECT user_id FROM project_members WHERE project_id = $1",
        project_id
    )
    .fetch_all(&mut *tx)
    .await?;

    let source_rows = sqlx::query!(
        "SELECT runner_id, id AS source_id FROM sources WHERE project_id = $1",
        project_id
    )
    .fetch_all(&mut *tx)
    .await?;

    let mut deletions = Vec::with_capacity(source_rows.len());
    if !source_rows.is_empty() {
        let mut ids = Vec::with_capacity(source_rows.len());
        let mut runner_ids = Vec::with_capacity(source_rows.len());
        let mut source_ids = Vec::with_capacity(source_rows.len());
        for row in source_rows {
            ids.push(Uuid::now_v7());
            runner_ids.push(row.runner_id);
            source_ids.push(row.source_id);
        }
        deletions = sqlx::query_as!(
            PendingSecretDeletion,
            "INSERT INTO pending_secret_deletions (id, runner_id, source_id)
             SELECT * FROM UNNEST($1::uuid[], $2::uuid[], $3::uuid[])
             ON CONFLICT (runner_id, source_id) DO UPDATE SET id = pending_secret_deletions.id
             RETURNING id, runner_id, source_id",
            &ids,
            &runner_ids,
            &source_ids
        )
        .fetch_all(&mut *tx)
        .await?;
    }

    sqlx::query!("DELETE FROM projects WHERE id = $1", project_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Some(DeletedProject {
        deletions,
        member_user_ids,
    }))
}

pub async fn exists(db: &PgPool, project_id: Uuid) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT FROM projects WHERE id = $1) AS "exists!""#,
        project_id
    )
    .fetch_one(db)
    .await
}

pub async fn list_shared_owned_projects(
    db: &PgPool,
    owner_id: Uuid,
) -> Result<Vec<SharedProjectRow>, sqlx::Error> {
    sqlx::query_as!(
        SharedProjectRow,
        r#"SELECT p.id, p.name, count(pm.id) AS "member_count!"
           FROM projects p
           JOIN project_members pm ON pm.project_id = p.id
           WHERE p.owner_id = $1
           GROUP BY p.id, p.name, p.created_at
           HAVING count(pm.id) > 1
           ORDER BY p.created_at DESC, p.id DESC"#,
        owner_id
    )
    .fetch_all(db)
    .await
}
