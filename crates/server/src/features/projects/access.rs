use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use utoipa::ToSchema;
use uuid::Uuid;

use super::queries;
use crate::error::ApiError;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ProjectPermission {
    /// View project metadata and member display names.
    ViewProject,
    /// Rename the project or change its attached runner.
    ManageProject,
    /// Permanently delete the project.
    DeleteProject,
    /// Invite, resend, withdraw, change roles, remove members, and view member log/emails.
    ManageMembers,
    /// Leave a shared project (non-owners only).
    LeaveProject,
    /// Manage connectors, create/edit/delete/test/refresh sources and secrets.
    ManageSources,
    /// List sources, browse catalog schemas/tables/columns, and receive source discovery events.
    BrowseSources,
    /// Edit user descriptions on catalog tables and columns.
    EditDescriptions,
    /// Run read-only SQL queries, view query history/rows, and receive query events.
    RunQueries,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RoleRights {
    pub owner: bool,
    pub editor: bool,
    pub viewer: bool,
}

impl ProjectPermission {
    pub const ALL: &[Self] = &[
        Self::ViewProject,
        Self::ManageProject,
        Self::DeleteProject,
        Self::ManageMembers,
        Self::LeaveProject,
        Self::ManageSources,
        Self::BrowseSources,
        Self::EditDescriptions,
        Self::RunQueries,
    ];

    /// The single rights table used by every HTTP endpoint and WebSocket message.
    #[rustfmt::skip]
    pub const fn rights(self) -> RoleRights {
        match self {
            Self::ViewProject      => RoleRights { owner: true,  editor: true,  viewer: true  },
            Self::ManageProject    => RoleRights { owner: true,  editor: false, viewer: false },
            Self::DeleteProject    => RoleRights { owner: true,  editor: false, viewer: false },
            Self::ManageMembers    => RoleRights { owner: true,  editor: false, viewer: false },
            Self::LeaveProject     => RoleRights { owner: false, editor: true,  viewer: true  },
            Self::ManageSources    => RoleRights { owner: true,  editor: false, viewer: false },
            Self::BrowseSources    => RoleRights { owner: true,  editor: true,  viewer: false },
            Self::EditDescriptions => RoleRights { owner: true,  editor: true,  viewer: false },
            Self::RunQueries       => RoleRights { owner: true,  editor: true,  viewer: false },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProjectRole {
    Owner,
    Editor,
    Viewer,
}

impl ProjectRole {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Owner => "owner",
            Self::Editor => "editor",
            Self::Viewer => "viewer",
        }
    }

    pub fn from_db(raw: &str) -> Option<Self> {
        match raw {
            "owner" => Some(Self::Owner),
            "editor" => Some(Self::Editor),
            "viewer" => Some(Self::Viewer),
            _ => None,
        }
    }

    pub const fn allows(self, permission: ProjectPermission) -> bool {
        let rights = permission.rights();
        match self {
            Self::Owner => rights.owner,
            Self::Editor => rights.editor,
            Self::Viewer => rights.viewer,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProjectAccess {
    pub project_id: Uuid,
    pub owner_id: Uuid,
    pub role: ProjectRole,
}

#[derive(Serialize)]
#[serde(tag = "type", rename = "project_access_changed")]
pub struct ProjectAccessChangedEvent {
    pub project_id: Uuid,
    pub role: Option<ProjectRole>,
}

#[derive(Serialize)]
#[serde(tag = "type", rename = "project_members_changed")]
pub struct ProjectMembersChangedEvent {
    pub project_id: Uuid,
}

/// Checks whether `user_id` holds `permission` on `project_id`.
///
/// Non-members always receive `404 not_found` so callers cannot probe project existence.
/// Members lacking the permission receive `403 forbidden`.
pub async fn require_project_access(
    db: &PgPool,
    user_id: Uuid,
    project_id: Uuid,
    permission: ProjectPermission,
) -> Result<ProjectAccess, ApiError> {
    let Some(access) = queries::project_access(db, user_id, project_id).await? else {
        return Err(ApiError::from_status(StatusCode::NOT_FOUND));
    };
    if !access.role.allows(permission) {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "forbidden"));
    }
    Ok(access)
}

/// Returns the subset of `candidate_user_ids` that currently hold `permission` on `project_id`.
/// Uses the same `ProjectRole::allows` check as HTTP handlers.
pub async fn allowed_project_recipients(
    db: &PgPool,
    project_id: Uuid,
    candidate_user_ids: &[Uuid],
    permission: ProjectPermission,
) -> Result<Vec<Uuid>, sqlx::Error> {
    if candidate_user_ids.is_empty() {
        return Ok(Vec::new());
    }
    let members = queries::member_roles_for_users(db, project_id, candidate_user_ids).await?;
    Ok(members
        .into_iter()
        .filter(|(_, role)| role.allows(permission))
        .map(|(user_id, _)| user_id)
        .collect())
}

#[cfg(test)]
mod tests {
    use super::{ProjectPermission, ProjectRole};

    #[test]
    fn rights_table_enforces_owner_editor_viewer_matrix() {
        for &perm in ProjectPermission::ALL {
            let rights = perm.rights();
            assert_eq!(ProjectRole::Owner.allows(perm), rights.owner, "{perm:?}");
            assert_eq!(ProjectRole::Editor.allows(perm), rights.editor, "{perm:?}");
            assert_eq!(ProjectRole::Viewer.allows(perm), rights.viewer, "{perm:?}");
        }

        assert!(ProjectRole::Owner.allows(ProjectPermission::ManageMembers));
        assert!(ProjectRole::Owner.allows(ProjectPermission::ManageSources));
        assert!(ProjectRole::Owner.allows(ProjectPermission::DeleteProject));
        assert!(!ProjectRole::Owner.allows(ProjectPermission::LeaveProject));

        assert!(ProjectRole::Editor.allows(ProjectPermission::ViewProject));
        assert!(ProjectRole::Editor.allows(ProjectPermission::BrowseSources));
        assert!(ProjectRole::Editor.allows(ProjectPermission::EditDescriptions));
        assert!(ProjectRole::Editor.allows(ProjectPermission::RunQueries));
        assert!(ProjectRole::Editor.allows(ProjectPermission::LeaveProject));
        assert!(!ProjectRole::Editor.allows(ProjectPermission::ManageSources));
        assert!(!ProjectRole::Editor.allows(ProjectPermission::ManageMembers));
        assert!(!ProjectRole::Editor.allows(ProjectPermission::ManageProject));
        assert!(!ProjectRole::Editor.allows(ProjectPermission::DeleteProject));

        assert!(ProjectRole::Viewer.allows(ProjectPermission::ViewProject));
        assert!(ProjectRole::Viewer.allows(ProjectPermission::LeaveProject));
        assert!(!ProjectRole::Viewer.allows(ProjectPermission::BrowseSources));
        assert!(!ProjectRole::Viewer.allows(ProjectPermission::EditDescriptions));
        assert!(!ProjectRole::Viewer.allows(ProjectPermission::RunQueries));
        assert!(!ProjectRole::Viewer.allows(ProjectPermission::ManageSources));
        assert!(!ProjectRole::Viewer.allows(ProjectPermission::ManageMembers));
        assert!(!ProjectRole::Viewer.allows(ProjectPermission::ManageProject));
        assert!(!ProjectRole::Viewer.allows(ProjectPermission::DeleteProject));
    }
}
