//! Projects, their ownership/permission gate, and their HTTP routes.

mod access;
mod queries;
mod routes;
mod words;

use utoipa_axum::{router::OpenApiRouter, routes};

pub use self::{
    access::{
        ProjectAccess, ProjectAccessChangedEvent, ProjectMembersChangedEvent, ProjectPermission,
        ProjectRole, allowed_project_recipients, require_project_access,
    },
    queries::{SharedProjectRow, list_shared_owned_projects},
};
use crate::state::AppState;

/// Project endpoints, all behind the login gate.
pub fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(routes::list_projects, routes::create_project))
        .routes(routes!(
            routes::get_project,
            routes::update_project,
            routes::delete_project
        ))
}
