//! Projects, their ownership/permission gate, and their HTTP routes.

mod access;
mod queries;
mod routes;
mod words;

use utoipa_axum::{router::OpenApiRouter, routes};

pub use self::access::{ProjectAccess, ProjectPermission, ProjectRole, require_project_access};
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
