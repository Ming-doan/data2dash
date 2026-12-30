use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use utoipa::ToSchema;
use uuid::Uuid;

use super::{
    messages,
    queries::{
        self, AcceptInvitationOutcome, ChangeRoleOutcome, CreateInvitationOutcome, InvitationRow,
        InviteRole, MemberEventRow, MemberRow, NewInvitation, RemoveMemberOutcome,
        ResendInvitationOutcome,
    },
};
use crate::{
    error::{ApiError, ErrorBody},
    features::{
        accounts::{self, CurrentUser},
        projects::{
            ProjectAccessChangedEvent, ProjectMembersChangedEvent, ProjectPermission, ProjectRole,
            require_project_access,
        },
    },
    mail::Language,
    state::AppState,
};

#[derive(Serialize, ToSchema)]
pub struct ProjectMember {
    pub id: Uuid,
    pub user_id: Uuid,
    pub role: ProjectRole,
    #[schema(required)]
    pub display_name: Option<String>,
    /// Visible only to the project owner. `null` for editors and viewers.
    #[schema(required)]
    pub email: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

impl ProjectMember {
    fn from_row(row: MemberRow, caller_role: ProjectRole) -> Self {
        Self {
            id: row.id,
            user_id: row.user_id,
            role: ProjectRole::from_db(&row.role).unwrap_or(ProjectRole::Viewer),
            display_name: row.display_name,
            email: (caller_role == ProjectRole::Owner).then_some(row.email),
            created_at: row.created_at,
        }
    }
}

#[derive(Serialize, ToSchema)]
pub struct ProjectInvitation {
    pub id: Uuid,
    pub email: String,
    pub role: InviteRole,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub expires_at: OffsetDateTime,
}

impl From<InvitationRow> for ProjectInvitation {
    fn from(row: InvitationRow) -> Self {
        Self {
            id: row.id,
            email: row.email,
            role: InviteRole::from_db(&row.role).unwrap_or(InviteRole::Viewer),
            created_at: row.created_at,
            expires_at: row.expires_at,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum MemberAction {
    Invited,
    InvitationResent,
    InvitationWithdrawn,
    Joined,
    RoleChanged,
    Removed,
    Left,
}

impl MemberAction {
    fn from_db(raw: &str) -> Self {
        match raw {
            "invited" => Self::Invited,
            "invitation_resent" => Self::InvitationResent,
            "invitation_withdrawn" => Self::InvitationWithdrawn,
            "joined" => Self::Joined,
            "role_changed" => Self::RoleChanged,
            "removed" => Self::Removed,
            "left" => Self::Left,
            _ => Self::Joined,
        }
    }
}

#[derive(Serialize, ToSchema)]
pub struct MemberEvent {
    pub id: Uuid,
    pub action: MemberAction,
    #[schema(required)]
    pub actor_name: Option<String>,
    #[schema(required)]
    pub actor_email: Option<String>,
    pub actor_former: bool,
    #[schema(required)]
    pub target_name: Option<String>,
    #[schema(required)]
    pub target_email: Option<String>,
    pub target_former: bool,
    #[schema(required)]
    pub old_role: Option<ProjectRole>,
    #[schema(required)]
    pub new_role: Option<ProjectRole>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

impl From<MemberEventRow> for MemberEvent {
    fn from(row: MemberEventRow) -> Self {
        let actor_former = row.actor_id.is_none();
        let target_former = row.target_user_id.is_none() && row.target_email.is_none();
        let target_email = row.target_user_email.or(row.target_email);
        Self {
            id: row.id,
            action: MemberAction::from_db(&row.action),
            actor_name: row.actor_name,
            actor_email: row.actor_email,
            actor_former,
            target_name: row.target_name,
            target_email,
            target_former,
            old_role: row.old_role.as_deref().and_then(ProjectRole::from_db),
            new_role: row.new_role.as_deref().and_then(ProjectRole::from_db),
            created_at: row.created_at,
        }
    }
}

#[derive(Deserialize, ToSchema)]
pub struct CreateInvitation {
    pub email: String,
    pub role: InviteRole,
}

#[derive(Deserialize, ToSchema)]
pub struct ChangeMemberRole {
    pub role: InviteRole,
}

#[derive(Deserialize, ToSchema)]
pub struct AcceptInvitation {
    pub token: String,
}

#[derive(Serialize, ToSchema)]
pub struct AcceptedInvitation {
    pub project_id: Uuid,
    pub role: ProjectRole,
}

fn not_found() -> ApiError {
    ApiError::from_status(StatusCode::NOT_FOUND)
}

fn link_invalid() -> ApiError {
    ApiError::new(StatusCode::BAD_REQUEST, "link_invalid")
}

fn send_invitation_email(
    state: &AppState,
    to: String,
    language: Language,
    project_name: String,
    inviter_name: Option<String>,
    role: InviteRole,
    token: String,
) {
    let link = format!("{}/invite#token={token}", state.config.public_origin);
    let letter = messages::invitation_letter(
        language,
        &project_name,
        inviter_name.as_deref(),
        role,
        &link,
    );
    let bg_state = state.clone();
    state.connections.spawn(async move {
        bg_state.mailer.send(&to, letter).await;
    });
}

async fn notify_members_changed(state: &AppState, project_id: Uuid) {
    state
        .live
        .publish_project(
            &state.db,
            project_id,
            ProjectPermission::ViewProject,
            &ProjectMembersChangedEvent { project_id },
        )
        .await;
}

/// Lists project members. Email addresses are included only when the caller is the owner.
#[utoipa::path(
    get,
    path = "/api/v1/projects/{project_id}/members",
    params(("project_id" = Uuid, Path)),
    responses((status = OK, body = [ProjectMember]), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn list_members(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(project_id): Path<Uuid>,
) -> Result<Json<Vec<ProjectMember>>, ApiError> {
    let access = require_project_access(
        &state.db,
        user.id,
        project_id,
        ProjectPermission::ViewProject,
    )
    .await?;
    let rows = queries::list_members(&state.db, access.project_id).await?;
    Ok(Json(
        rows.into_iter()
            .map(|row| ProjectMember::from_row(row, access.role))
            .collect(),
    ))
}

/// Changes a non-owner member's role (`editor` or `viewer`).
#[utoipa::path(
    patch,
    path = "/api/v1/projects/{project_id}/members/{member_id}",
    params(("project_id" = Uuid, Path), ("member_id" = Uuid, Path)),
    request_body = ChangeMemberRole,
    responses((status = OK, body = ProjectMember), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn change_member_role(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((project_id, member_id)): Path<(Uuid, Uuid)>,
    Json(body): Json<ChangeMemberRole>,
) -> Result<Json<ProjectMember>, ApiError> {
    let access = require_project_access(
        &state.db,
        user.id,
        project_id,
        ProjectPermission::ManageMembers,
    )
    .await?;

    match queries::change_member_role(&state.db, access.project_id, member_id, user.id, body.role)
        .await?
    {
        ChangeRoleOutcome::Updated { member, changed } => {
            if changed {
                if body.role == InviteRole::Viewer {
                    state
                        .query_runs
                        .cancel_project_user(access.project_id, member.user_id);
                    state
                        .chat_turns
                        .cancel_project_user(access.project_id, member.user_id);
                }
                state.live.publish(
                    member.user_id,
                    &ProjectAccessChangedEvent {
                        project_id: access.project_id,
                        role: Some(body.role.into_project_role()),
                    },
                );
                notify_members_changed(&state, access.project_id).await;
            }
            Ok(Json(ProjectMember::from_row(member, access.role)))
        }
        ChangeRoleOutcome::NotFound => Err(not_found()),
        ChangeRoleOutcome::OwnerFixed => {
            Err(ApiError::new(StatusCode::BAD_REQUEST, "owner_role_fixed"))
        }
    }
}

/// Removes a non-owner member from the project.
#[utoipa::path(
    delete,
    path = "/api/v1/projects/{project_id}/members/{member_id}",
    params(("project_id" = Uuid, Path), ("member_id" = Uuid, Path)),
    responses((status = NO_CONTENT), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn remove_member(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((project_id, member_id)): Path<(Uuid, Uuid)>,
) -> Result<StatusCode, ApiError> {
    let access = require_project_access(
        &state.db,
        user.id,
        project_id,
        ProjectPermission::ManageMembers,
    )
    .await?;

    match queries::remove_member(&state.db, access.project_id, member_id, user.id).await? {
        RemoveMemberOutcome::Removed { user_id } => {
            state
                .query_runs
                .cancel_project_user(access.project_id, user_id);
            state
                .chat_turns
                .cancel_project_user(access.project_id, user_id);
            state.live.publish(
                user_id,
                &ProjectAccessChangedEvent {
                    project_id: access.project_id,
                    role: None,
                },
            );
            notify_members_changed(&state, access.project_id).await;
            Ok(StatusCode::NO_CONTENT)
        }
        RemoveMemberOutcome::NotFound => Err(not_found()),
        RemoveMemberOutcome::OwnerFixed => {
            Err(ApiError::new(StatusCode::BAD_REQUEST, "owner_role_fixed"))
        }
    }
}

/// Lets a non-owner member leave a shared project.
#[utoipa::path(
    post,
    path = "/api/v1/projects/{project_id}/leave",
    params(("project_id" = Uuid, Path)),
    responses((status = NO_CONTENT), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn leave_project(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(project_id): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    let access = require_project_access(
        &state.db,
        user.id,
        project_id,
        ProjectPermission::LeaveProject,
    )
    .await?;

    if queries::leave_project(&state.db, access.project_id, user.id, &user.email).await? {
        state
            .query_runs
            .cancel_project_user(access.project_id, user.id);
        state
            .chat_turns
            .cancel_project_user(access.project_id, user.id);
        state.live.publish(
            user.id,
            &ProjectAccessChangedEvent {
                project_id: access.project_id,
                role: None,
            },
        );
        notify_members_changed(&state, access.project_id).await;
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(not_found())
    }
}

/// Lists recent membership changes for the project owner.
#[utoipa::path(
    get,
    path = "/api/v1/projects/{project_id}/members/log",
    params(("project_id" = Uuid, Path)),
    responses((status = OK, body = [MemberEvent]), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn list_member_log(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(project_id): Path<Uuid>,
) -> Result<Json<Vec<MemberEvent>>, ApiError> {
    let access = require_project_access(
        &state.db,
        user.id,
        project_id,
        ProjectPermission::ManageMembers,
    )
    .await?;
    let rows = queries::list_member_events(&state.db, access.project_id).await?;
    Ok(Json(rows.into_iter().map(MemberEvent::from).collect()))
}

/// Lists unexpired pending invitations for the project owner.
#[utoipa::path(
    get,
    path = "/api/v1/projects/{project_id}/invitations",
    params(("project_id" = Uuid, Path)),
    responses((status = OK, body = [ProjectInvitation]), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn list_invitations(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(project_id): Path<Uuid>,
) -> Result<Json<Vec<ProjectInvitation>>, ApiError> {
    let access = require_project_access(
        &state.db,
        user.id,
        project_id,
        ProjectPermission::ManageMembers,
    )
    .await?;
    let rows = queries::list_invitations(&state.db, access.project_id).await?;
    Ok(Json(
        rows.into_iter().map(ProjectInvitation::from).collect(),
    ))
}

/// Creates a pending invitation and emails a 7-day link to the address.
#[utoipa::path(
    post,
    path = "/api/v1/projects/{project_id}/invitations",
    params(("project_id" = Uuid, Path)),
    request_body = CreateInvitation,
    responses((status = CREATED, body = ProjectInvitation), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn create_invitation(
    State(state): State<AppState>,
    user: CurrentUser,
    language: Language,
    Path(project_id): Path<Uuid>,
    Json(body): Json<CreateInvitation>,
) -> Result<(StatusCode, Json<ProjectInvitation>), ApiError> {
    let access = require_project_access(
        &state.db,
        user.id,
        project_id,
        ProjectPermission::ManageMembers,
    )
    .await?;
    let email = accounts::normalize_email(&body.email)
        .ok_or_else(|| ApiError::new(StatusCode::BAD_REQUEST, "invalid_email"))?;

    let token = accounts::generate_token();
    let token_hash = accounts::hash_token(&token);
    let max_members = state.config.project_members_max as i64;
    let outcome = queries::create_invitation(
        &state.db,
        NewInvitation {
            project_id: access.project_id,
            actor_id: user.id,
            email: &email,
            role: body.role,
            token_hash: &token_hash,
            max_members,
        },
        || state.member_limits.check_invite(user.id, &email),
    )
    .await??;

    match outcome {
        CreateInvitationOutcome::Created {
            invitation,
            project_name,
            recipient_language,
        } => {
            send_invitation_email(
                &state,
                email,
                recipient_language.unwrap_or(language),
                project_name,
                user.display_name,
                body.role,
                token,
            );
            notify_members_changed(&state, access.project_id).await;
            Ok((
                StatusCode::CREATED,
                Json(ProjectInvitation::from(invitation)),
            ))
        }
        CreateInvitationOutcome::AlreadyMember => {
            Err(ApiError::new(StatusCode::CONFLICT, "already_a_member"))
        }
        CreateInvitationOutcome::AlreadyPending => Err(ApiError::new(
            StatusCode::CONFLICT,
            "invitation_already_pending",
        )),
        CreateInvitationOutcome::MemberLimitReached => Err(ApiError::new(
            StatusCode::CONFLICT,
            "project_member_limit_reached",
        )),
        CreateInvitationOutcome::TooManyInvitations => {
            Err(ApiError::new(StatusCode::CONFLICT, "too_many_invitations"))
        }
        CreateInvitationOutcome::ProjectNotFound => Err(not_found()),
    }
}

/// Rotates an unexpired invitation's token, extends its 7-day expiry, and resends the email.
#[utoipa::path(
    post,
    path = "/api/v1/projects/{project_id}/invitations/{invitation_id}/resend",
    params(("project_id" = Uuid, Path), ("invitation_id" = Uuid, Path)),
    responses((status = OK, body = ProjectInvitation), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn resend_invitation(
    State(state): State<AppState>,
    user: CurrentUser,
    language: Language,
    Path((project_id, invitation_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<ProjectInvitation>, ApiError> {
    let access = require_project_access(
        &state.db,
        user.id,
        project_id,
        ProjectPermission::ManageMembers,
    )
    .await?;

    let token = accounts::generate_token();
    let token_hash = accounts::hash_token(&token);
    let outcome = queries::resend_invitation(
        &state.db,
        access.project_id,
        invitation_id,
        user.id,
        &token_hash,
        |email| state.member_limits.check_invite(user.id, email),
    )
    .await??;

    match outcome {
        ResendInvitationOutcome::Resent {
            invitation,
            project_name,
            recipient_language,
        } => {
            let role = InviteRole::from_db(&invitation.role).unwrap_or(InviteRole::Viewer);
            send_invitation_email(
                &state,
                invitation.email.clone(),
                recipient_language.unwrap_or(language),
                project_name,
                user.display_name,
                role,
                token,
            );
            notify_members_changed(&state, access.project_id).await;
            Ok(Json(ProjectInvitation::from(invitation)))
        }
        ResendInvitationOutcome::NotFound => Err(not_found()),
    }
}

/// Withdraws a pending invitation so its link can no longer be used.
#[utoipa::path(
    delete,
    path = "/api/v1/projects/{project_id}/invitations/{invitation_id}",
    params(("project_id" = Uuid, Path), ("invitation_id" = Uuid, Path)),
    responses((status = NO_CONTENT), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn withdraw_invitation(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((project_id, invitation_id)): Path<(Uuid, Uuid)>,
) -> Result<StatusCode, ApiError> {
    let access = require_project_access(
        &state.db,
        user.id,
        project_id,
        ProjectPermission::ManageMembers,
    )
    .await?;

    if queries::withdraw_invitation(&state.db, access.project_id, invitation_id, user.id).await? {
        notify_members_changed(&state, access.project_id).await;
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(not_found())
    }
}

/// Accepts a project invitation for the logged-in user's verified email address.
#[utoipa::path(
    post,
    path = "/api/v1/invitations/accept",
    request_body = AcceptInvitation,
    responses((status = OK, body = AcceptedInvitation), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn accept_invitation(
    State(state): State<AppState>,
    user: CurrentUser,
    Json(body): Json<AcceptInvitation>,
) -> Result<Json<AcceptedInvitation>, ApiError> {
    let token = body.token.trim();
    if token.is_empty() {
        return Err(link_invalid());
    }
    let token_hash = accounts::hash_token(token);
    let max_members = state.config.project_members_max as i64;

    match queries::accept_invitation(&state.db, user.id, &token_hash, max_members).await? {
        AcceptInvitationOutcome::Accepted { project_id, role } => {
            state.live.publish(
                user.id,
                &ProjectAccessChangedEvent {
                    project_id,
                    role: Some(role),
                },
            );
            notify_members_changed(&state, project_id).await;
            Ok(Json(AcceptedInvitation { project_id, role }))
        }
        AcceptInvitationOutcome::InvalidOrExpired => Err(link_invalid()),
        AcceptInvitationOutcome::EmailMismatch => Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "invitation_email_mismatch",
        )),
        AcceptInvitationOutcome::MemberLimitReached => Err(ApiError::new(
            StatusCode::CONFLICT,
            "project_member_limit_reached",
        )),
    }
}
