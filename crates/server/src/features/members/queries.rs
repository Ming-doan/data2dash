use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, PgExecutor, PgPool};
use time::OffsetDateTime;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::{error::ApiError, features::projects::ProjectRole, mail::Language};

const MAX_PENDING_INVITATIONS_PER_PROJECT: i64 = 50;
const INVITATION_LIFETIME_SECONDS: f64 = 7.0 * 24.0 * 60.0 * 60.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum InviteRole {
    Editor,
    Viewer,
}

impl InviteRole {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Editor => "editor",
            Self::Viewer => "viewer",
        }
    }

    pub fn from_db(raw: &str) -> Option<Self> {
        match raw {
            "editor" => Some(Self::Editor),
            "viewer" => Some(Self::Viewer),
            _ => None,
        }
    }

    pub const fn into_project_role(self) -> ProjectRole {
        match self {
            Self::Editor => ProjectRole::Editor,
            Self::Viewer => ProjectRole::Viewer,
        }
    }
}

pub struct MemberRow {
    pub id: Uuid,
    pub user_id: Uuid,
    pub role: String,
    pub display_name: Option<String>,
    pub email: String,
    pub created_at: OffsetDateTime,
}

pub struct InvitationRow {
    pub id: Uuid,
    pub email: String,
    pub role: String,
    pub created_at: OffsetDateTime,
    pub expires_at: OffsetDateTime,
}

pub struct MemberEventRow {
    pub id: Uuid,
    pub action: String,
    pub actor_id: Option<Uuid>,
    pub actor_name: Option<String>,
    pub actor_email: Option<String>,
    pub target_user_id: Option<Uuid>,
    pub target_name: Option<String>,
    pub target_user_email: Option<String>,
    pub target_email: Option<String>,
    pub old_role: Option<String>,
    pub new_role: Option<String>,
    pub created_at: OffsetDateTime,
}

pub enum CreateInvitationOutcome {
    Created {
        invitation: InvitationRow,
        project_name: String,
        recipient_language: Option<Language>,
    },
    AlreadyMember,
    AlreadyPending,
    MemberLimitReached,
    TooManyInvitations,
    ProjectNotFound,
}

pub enum ResendInvitationOutcome {
    Resent {
        invitation: InvitationRow,
        project_name: String,
        recipient_language: Option<Language>,
    },
    NotFound,
}

pub enum AcceptInvitationOutcome {
    Accepted { project_id: Uuid, role: ProjectRole },
    InvalidOrExpired,
    EmailMismatch,
    MemberLimitReached,
}

pub enum ChangeRoleOutcome {
    Updated { member: MemberRow, changed: bool },
    NotFound,
    OwnerFixed,
}

pub enum RemoveMemberOutcome {
    Removed { user_id: Uuid },
    NotFound,
    OwnerFixed,
}

fn parse_user_language(raw: Option<&str>) -> Option<Language> {
    match raw {
        Some("en") => Some(Language::En),
        Some("vi") => Some(Language::Vi),
        _ => None,
    }
}

pub async fn list_members(db: &PgPool, project_id: Uuid) -> Result<Vec<MemberRow>, sqlx::Error> {
    sqlx::query_as!(
        MemberRow,
        "SELECT pm.id, pm.user_id, pm.role, u.display_name, u.email, pm.created_at
         FROM project_members pm
         JOIN users u ON u.id = pm.user_id
         WHERE pm.project_id = $1
         ORDER BY CASE pm.role WHEN 'owner' THEN 0 WHEN 'editor' THEN 1 ELSE 2 END,
                  pm.created_at ASC, pm.id ASC",
        project_id
    )
    .fetch_all(db)
    .await
}

pub async fn list_invitations(
    db: &PgPool,
    project_id: Uuid,
) -> Result<Vec<InvitationRow>, sqlx::Error> {
    sqlx::query_as!(
        InvitationRow,
        "SELECT id, email, role, created_at, expires_at
         FROM project_invitations
         WHERE project_id = $1 AND expires_at > now()
         ORDER BY created_at DESC, id DESC",
        project_id
    )
    .fetch_all(db)
    .await
}

pub async fn list_member_events(
    db: &PgPool,
    project_id: Uuid,
) -> Result<Vec<MemberEventRow>, sqlx::Error> {
    sqlx::query_as!(
        MemberEventRow,
        r#"SELECT e.id, e.action,
                  e.actor_id,
                  actor.display_name AS "actor_name?",
                  actor.email AS "actor_email?",
                  e.target_user_id,
                  target.display_name AS "target_name?",
                  target.email AS "target_user_email?",
                  e.target_email,
                  e.old_role, e.new_role, e.created_at
           FROM project_member_events e
           LEFT JOIN users actor ON actor.id = e.actor_id
           LEFT JOIN users target ON target.id = e.target_user_id
           WHERE e.project_id = $1
           ORDER BY e.created_at DESC, e.id DESC
           LIMIT 100"#,
        project_id
    )
    .fetch_all(db)
    .await
}

#[allow(clippy::too_many_arguments)]
async fn log_event(
    tx: &mut PgConnection,
    project_id: Uuid,
    actor_id: Option<Uuid>,
    target_user_id: Option<Uuid>,
    target_email: Option<&str>,
    action: &str,
    old_role: Option<&str>,
    new_role: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "INSERT INTO project_member_events
             (id, project_id, actor_id, target_user_id, target_email, action, old_role, new_role)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
        Uuid::now_v7(),
        project_id,
        actor_id,
        target_user_id,
        target_email,
        action,
        old_role,
        new_role
    )
    .execute(tx)
    .await?;
    Ok(())
}

async fn recipient_language(
    tx: &mut PgConnection,
    email: &str,
) -> Result<Option<Language>, sqlx::Error> {
    let raw = sqlx::query_scalar!(
        "SELECT language FROM users WHERE email = $1 AND email_verified_at IS NOT NULL",
        email
    )
    .fetch_optional(tx)
    .await?;
    Ok(parse_user_language(raw.flatten().as_deref()))
}

pub struct NewInvitation<'a> {
    pub project_id: Uuid,
    pub actor_id: Uuid,
    pub email: &'a str,
    pub role: InviteRole,
    pub token_hash: &'a [u8],
    pub max_members: i64,
}

pub async fn create_invitation(
    db: &PgPool,
    invite: NewInvitation<'_>,
    check_limit: impl FnOnce() -> Result<(), ApiError>,
) -> Result<Result<CreateInvitationOutcome, ApiError>, sqlx::Error> {
    let NewInvitation {
        project_id,
        actor_id,
        email,
        role,
        token_hash,
        max_members,
    } = invite;
    let mut tx = db.begin().await?;
    let project_name = sqlx::query_scalar!(
        "SELECT name FROM projects WHERE id = $1 FOR UPDATE",
        project_id
    )
    .fetch_optional(&mut *tx)
    .await?;
    let Some(project_name) = project_name else {
        return Ok(Ok(CreateInvitationOutcome::ProjectNotFound));
    };

    let already_member = sqlx::query_scalar!(
        r#"SELECT EXISTS (
             SELECT 1 FROM project_members pm
             JOIN users u ON u.id = pm.user_id
             WHERE pm.project_id = $1 AND u.email = $2
           ) AS "exists!""#,
        project_id,
        email
    )
    .fetch_one(&mut *tx)
    .await?;
    if already_member {
        return Ok(Ok(CreateInvitationOutcome::AlreadyMember));
    }

    let member_count = sqlx::query_scalar!(
        r#"SELECT count(*) AS "count!" FROM project_members WHERE project_id = $1"#,
        project_id
    )
    .fetch_one(&mut *tx)
    .await?;
    if member_count >= max_members {
        return Ok(Ok(CreateInvitationOutcome::MemberLimitReached));
    }

    sqlx::query!(
        "DELETE FROM project_invitations
         WHERE project_id = $1 AND email = $2 AND expires_at <= now()",
        project_id,
        email
    )
    .execute(&mut *tx)
    .await?;

    let already_pending = sqlx::query_scalar!(
        r#"SELECT EXISTS (
             SELECT 1 FROM project_invitations
             WHERE project_id = $1 AND email = $2 AND expires_at > now()
           ) AS "exists!""#,
        project_id,
        email
    )
    .fetch_one(&mut *tx)
    .await?;
    if already_pending {
        return Ok(Ok(CreateInvitationOutcome::AlreadyPending));
    }

    let pending_count = sqlx::query_scalar!(
        r#"SELECT count(*) AS "count!" FROM project_invitations
           WHERE project_id = $1 AND expires_at > now()"#,
        project_id
    )
    .fetch_one(&mut *tx)
    .await?;
    if pending_count >= MAX_PENDING_INVITATIONS_PER_PROJECT {
        return Ok(Ok(CreateInvitationOutcome::TooManyInvitations));
    }

    if let Err(limit_err) = check_limit() {
        return Ok(Err(limit_err));
    }

    let invitation = sqlx::query_as!(
        InvitationRow,
        "INSERT INTO project_invitations (id, project_id, invited_by, email, role, token_hash, expires_at)
         VALUES ($1, $2, $3, $4, $5, $6, now() + make_interval(secs => $7))
         RETURNING id, email, role, created_at, expires_at",
        Uuid::now_v7(),
        project_id,
        actor_id,
        email,
        role.as_str(),
        token_hash,
        INVITATION_LIFETIME_SECONDS
    )
    .fetch_one(&mut *tx)
    .await?;

    log_event(
        &mut tx,
        project_id,
        Some(actor_id),
        None,
        Some(email),
        "invited",
        None,
        Some(role.as_str()),
    )
    .await?;

    let language = recipient_language(&mut tx, email).await?;
    tx.commit().await?;

    Ok(Ok(CreateInvitationOutcome::Created {
        invitation,
        project_name,
        recipient_language: language,
    }))
}

pub async fn resend_invitation(
    db: &PgPool,
    project_id: Uuid,
    invitation_id: Uuid,
    actor_id: Uuid,
    token_hash: &[u8],
    check_limit: impl FnOnce(&str) -> Result<(), ApiError>,
) -> Result<Result<ResendInvitationOutcome, ApiError>, sqlx::Error> {
    let mut tx = db.begin().await?;
    let project_name = sqlx::query_scalar!(
        "SELECT name FROM projects WHERE id = $1 FOR UPDATE",
        project_id
    )
    .fetch_optional(&mut *tx)
    .await?;
    let Some(project_name) = project_name else {
        return Ok(Ok(ResendInvitationOutcome::NotFound));
    };

    let existing = sqlx::query!(
        "SELECT id, email, role
         FROM project_invitations
         WHERE id = $1 AND project_id = $2 AND expires_at > now()
         FOR UPDATE",
        invitation_id,
        project_id
    )
    .fetch_optional(&mut *tx)
    .await?;
    let Some(existing) = existing else {
        return Ok(Ok(ResendInvitationOutcome::NotFound));
    };

    if let Err(limit_err) = check_limit(&existing.email) {
        return Ok(Err(limit_err));
    }

    let invitation = sqlx::query_as!(
        InvitationRow,
        "UPDATE project_invitations
         SET token_hash = $3,
             invited_by = $4,
             expires_at = now() + make_interval(secs => $5)
         WHERE id = $1 AND project_id = $2
         RETURNING id, email, role, created_at, expires_at",
        invitation_id,
        project_id,
        token_hash,
        actor_id,
        INVITATION_LIFETIME_SECONDS
    )
    .fetch_one(&mut *tx)
    .await?;

    log_event(
        &mut tx,
        project_id,
        Some(actor_id),
        None,
        Some(&existing.email),
        "invitation_resent",
        None,
        Some(&existing.role),
    )
    .await?;

    let language = recipient_language(&mut tx, &existing.email).await?;
    tx.commit().await?;

    Ok(Ok(ResendInvitationOutcome::Resent {
        invitation,
        project_name,
        recipient_language: language,
    }))
}

pub async fn withdraw_invitation(
    db: &PgPool,
    project_id: Uuid,
    invitation_id: Uuid,
    actor_id: Uuid,
) -> Result<bool, sqlx::Error> {
    let mut tx = db.begin().await?;
    let locked = sqlx::query!(
        "SELECT id FROM projects WHERE id = $1 FOR UPDATE",
        project_id
    )
    .fetch_optional(&mut *tx)
    .await?;
    if locked.is_none() {
        return Ok(false);
    }

    let deleted = sqlx::query!(
        "DELETE FROM project_invitations
         WHERE id = $1 AND project_id = $2
         RETURNING email, role",
        invitation_id,
        project_id
    )
    .fetch_optional(&mut *tx)
    .await?;
    let Some(deleted) = deleted else {
        return Ok(false);
    };

    log_event(
        &mut tx,
        project_id,
        Some(actor_id),
        None,
        Some(&deleted.email),
        "invitation_withdrawn",
        Some(&deleted.role),
        None,
    )
    .await?;
    tx.commit().await?;
    Ok(true)
}

pub async fn accept_invitation(
    db: &PgPool,
    user_id: Uuid,
    token_hash: &[u8],
    max_members: i64,
) -> Result<AcceptInvitationOutcome, sqlx::Error> {
    let Some(project_id) = sqlx::query_scalar!(
        "SELECT project_id FROM project_invitations WHERE token_hash = $1",
        token_hash
    )
    .fetch_optional(db)
    .await?
    else {
        return Ok(AcceptInvitationOutcome::InvalidOrExpired);
    };

    let mut tx = db.begin().await?;
    // Global lock order: lock `projects` before `project_invitations` / `project_members`.
    let locked = sqlx::query!(
        "SELECT id FROM projects WHERE id = $1 FOR UPDATE",
        project_id
    )
    .fetch_optional(&mut *tx)
    .await?;
    if locked.is_none() {
        return Ok(AcceptInvitationOutcome::InvalidOrExpired);
    }

    let inv = sqlx::query!(
        r#"SELECT id, email, role, (expires_at > now()) AS "valid!"
           FROM project_invitations
           WHERE token_hash = $1 AND project_id = $2
           FOR UPDATE"#,
        token_hash,
        project_id
    )
    .fetch_optional(&mut *tx)
    .await?;
    let Some(inv) = inv else {
        return Ok(AcceptInvitationOutcome::InvalidOrExpired);
    };
    if !inv.valid {
        return Ok(AcceptInvitationOutcome::InvalidOrExpired);
    }

    let user = sqlx::query!(
        r#"SELECT email, (email_verified_at IS NOT NULL) AS "verified!"
           FROM users
           WHERE id = $1"#,
        user_id
    )
    .fetch_optional(&mut *tx)
    .await?;
    let Some(user) = user else {
        return Ok(AcceptInvitationOutcome::InvalidOrExpired);
    };
    if !user.verified || user.email != inv.email {
        return Ok(AcceptInvitationOutcome::EmailMismatch);
    }

    let role = ProjectRole::from_db(&inv.role).unwrap_or(ProjectRole::Viewer);
    if role == ProjectRole::Owner {
        return Ok(AcceptInvitationOutcome::InvalidOrExpired);
    }

    let existing_member = sqlx::query!(
        "SELECT role FROM project_members WHERE project_id = $1 AND user_id = $2",
        project_id,
        user_id
    )
    .fetch_optional(&mut *tx)
    .await?;

    if let Some(existing) = existing_member {
        sqlx::query!("DELETE FROM project_invitations WHERE id = $1", inv.id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        let existing_role = ProjectRole::from_db(&existing.role).unwrap_or(role);
        return Ok(AcceptInvitationOutcome::Accepted {
            project_id,
            role: existing_role,
        });
    }

    let member_count = sqlx::query_scalar!(
        r#"SELECT count(*) AS "count!" FROM project_members WHERE project_id = $1"#,
        project_id
    )
    .fetch_one(&mut *tx)
    .await?;
    if member_count >= max_members {
        return Ok(AcceptInvitationOutcome::MemberLimitReached);
    }

    sqlx::query!("DELETE FROM project_invitations WHERE id = $1", inv.id)
        .execute(&mut *tx)
        .await?;

    sqlx::query!(
        "INSERT INTO project_members (id, project_id, user_id, role)
         VALUES ($1, $2, $3, $4)
         ON CONFLICT (project_id, user_id) DO NOTHING",
        Uuid::now_v7(),
        project_id,
        user_id,
        inv.role
    )
    .execute(&mut *tx)
    .await?;

    log_event(
        &mut tx,
        project_id,
        Some(user_id),
        Some(user_id),
        Some(&user.email),
        "joined",
        None,
        Some(&inv.role),
    )
    .await?;

    tx.commit().await?;
    Ok(AcceptInvitationOutcome::Accepted { project_id, role })
}

pub async fn change_member_role(
    db: &PgPool,
    project_id: Uuid,
    member_id: Uuid,
    actor_id: Uuid,
    new_role: InviteRole,
) -> Result<ChangeRoleOutcome, sqlx::Error> {
    let mut tx = db.begin().await?;
    let locked = sqlx::query!(
        "SELECT id FROM projects WHERE id = $1 FOR UPDATE",
        project_id
    )
    .fetch_optional(&mut *tx)
    .await?;
    if locked.is_none() {
        return Ok(ChangeRoleOutcome::NotFound);
    }

    let current = sqlx::query_as!(
        MemberRow,
        "SELECT pm.id, pm.user_id, pm.role, u.display_name, u.email, pm.created_at
         FROM project_members pm
         JOIN users u ON u.id = pm.user_id
         WHERE pm.id = $1 AND pm.project_id = $2
         FOR UPDATE OF pm",
        member_id,
        project_id
    )
    .fetch_optional(&mut *tx)
    .await?;
    let Some(current) = current else {
        return Ok(ChangeRoleOutcome::NotFound);
    };
    if current.role == ProjectRole::Owner.as_str() {
        return Ok(ChangeRoleOutcome::OwnerFixed);
    }
    if current.role == new_role.as_str() {
        tx.commit().await?;
        return Ok(ChangeRoleOutcome::Updated {
            member: current,
            changed: false,
        });
    }

    let updated = sqlx::query_as!(
        MemberRow,
        "UPDATE project_members pm
         SET role = $3, updated_at = now()
         FROM users u
         WHERE pm.id = $1 AND pm.project_id = $2 AND u.id = pm.user_id
         RETURNING pm.id, pm.user_id, pm.role, u.display_name, u.email, pm.created_at",
        member_id,
        project_id,
        new_role.as_str()
    )
    .fetch_one(&mut *tx)
    .await?;

    log_event(
        &mut tx,
        project_id,
        Some(actor_id),
        Some(current.user_id),
        Some(&current.email),
        "role_changed",
        Some(&current.role),
        Some(new_role.as_str()),
    )
    .await?;

    tx.commit().await?;
    Ok(ChangeRoleOutcome::Updated {
        member: updated,
        changed: true,
    })
}

pub async fn remove_member(
    db: &PgPool,
    project_id: Uuid,
    member_id: Uuid,
    actor_id: Uuid,
) -> Result<RemoveMemberOutcome, sqlx::Error> {
    let mut tx = db.begin().await?;
    let locked = sqlx::query!(
        "SELECT id FROM projects WHERE id = $1 FOR UPDATE",
        project_id
    )
    .fetch_optional(&mut *tx)
    .await?;
    if locked.is_none() {
        return Ok(RemoveMemberOutcome::NotFound);
    }

    let current = sqlx::query!(
        "SELECT pm.id, pm.user_id, pm.role, u.email
         FROM project_members pm
         JOIN users u ON u.id = pm.user_id
         WHERE pm.id = $1 AND pm.project_id = $2
         FOR UPDATE OF pm",
        member_id,
        project_id
    )
    .fetch_optional(&mut *tx)
    .await?;
    let Some(current) = current else {
        return Ok(RemoveMemberOutcome::NotFound);
    };
    if current.role == ProjectRole::Owner.as_str() {
        return Ok(RemoveMemberOutcome::OwnerFixed);
    }

    sqlx::query!(
        "DELETE FROM project_members WHERE id = $1 AND project_id = $2",
        member_id,
        project_id
    )
    .execute(&mut *tx)
    .await?;

    log_event(
        &mut tx,
        project_id,
        Some(actor_id),
        Some(current.user_id),
        Some(&current.email),
        "removed",
        Some(&current.role),
        None,
    )
    .await?;

    tx.commit().await?;
    Ok(RemoveMemberOutcome::Removed {
        user_id: current.user_id,
    })
}

pub async fn leave_project(
    db: &PgPool,
    project_id: Uuid,
    user_id: Uuid,
    user_email: &str,
) -> Result<bool, sqlx::Error> {
    let mut tx = db.begin().await?;
    let locked = sqlx::query!(
        "SELECT id FROM projects WHERE id = $1 FOR UPDATE",
        project_id
    )
    .fetch_optional(&mut *tx)
    .await?;
    if locked.is_none() {
        return Ok(false);
    }

    let deleted_role = sqlx::query_scalar!(
        "DELETE FROM project_members
         WHERE project_id = $1 AND user_id = $2 AND role <> 'owner'
         RETURNING role",
        project_id,
        user_id
    )
    .fetch_optional(&mut *tx)
    .await?;
    let Some(old_role) = deleted_role else {
        return Ok(false);
    };

    log_event(
        &mut tx,
        project_id,
        Some(user_id),
        Some(user_id),
        Some(user_email),
        "left",
        Some(&old_role),
        None,
    )
    .await?;

    tx.commit().await?;
    Ok(true)
}

/// Non-owner member of a project owned by a given account (used before owner account deletion).
pub struct OwnedProjectMember {
    pub project_id: Uuid,
    pub user_id: Uuid,
}

/// Projects where `user_id` is currently a non-owner member (used before account deletion).
pub async fn member_project_ids(
    db: impl PgExecutor<'_>,
    user_id: Uuid,
) -> Result<Vec<Uuid>, sqlx::Error> {
    sqlx::query_scalar!(
        "SELECT project_id FROM project_members WHERE user_id = $1 AND role <> 'owner'",
        user_id
    )
    .fetch_all(db)
    .await
}

/// All `(project_id, user_id)` non-owner memberships on projects owned by `owner_id`.
pub async fn owned_project_members(
    db: impl PgExecutor<'_>,
    owner_id: Uuid,
) -> Result<Vec<OwnedProjectMember>, sqlx::Error> {
    sqlx::query_as!(
        OwnedProjectMember,
        "SELECT pm.project_id, pm.user_id
         FROM project_members pm
         INNER JOIN projects p ON p.id = pm.project_id
         WHERE p.owner_id = $1 AND pm.user_id <> $1",
        owner_id
    )
    .fetch_all(db)
    .await
}

/// Removes the deleted user's email from historical membership events while keeping the events
/// themselves so their activity remains attributed to "Former member".
pub async fn scrub_deleted_user_events(
    tx: &mut PgConnection,
    user_id: Uuid,
    email: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE project_member_events
         SET target_email = NULL
         WHERE target_user_id = $1 OR target_email = $2",
        user_id,
        email
    )
    .execute(tx)
    .await?;
    Ok(())
}
