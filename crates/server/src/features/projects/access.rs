use axum::http::StatusCode;
use sqlx::PgPool;
use uuid::Uuid;

use super::queries;
use crate::error::ApiError;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProjectPermission {
    View,
    Manage,
    ManageSources,
    Delete,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProjectRole {
    Owner,
}

impl ProjectRole {
    pub const fn allows(self, permission: ProjectPermission) -> bool {
        match self {
            Self::Owner => match permission {
                ProjectPermission::View
                | ProjectPermission::Manage
                | ProjectPermission::ManageSources
                | ProjectPermission::Delete => true,
            },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProjectAccess {
    pub project_id: Uuid,
    pub owner_id: Uuid,
    pub role: ProjectRole,
}

/// Checks whether `user_id` holds `permission` on `project_id`.
///
/// Non-members always receive `404 not_found` so callers cannot probe project existence.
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

#[cfg(test)]
mod tests {
    use super::{ProjectPermission, ProjectRole};

    #[test]
    fn owner_has_every_permission() {
        assert!(ProjectRole::Owner.allows(ProjectPermission::View));
        assert!(ProjectRole::Owner.allows(ProjectPermission::Manage));
        assert!(ProjectRole::Owner.allows(ProjectPermission::ManageSources));
        assert!(ProjectRole::Owner.allows(ProjectPermission::Delete));
    }
}
