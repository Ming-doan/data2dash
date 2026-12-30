//! Saved SQL queries scoped to a project.

#[allow(clippy::module_inception)]
mod queries;
mod routes;
mod types;

use utoipa_axum::{router::OpenApiRouter, routes};

pub use self::{
    queries::{
        NewSavedQuery, SavedQueryRow, UpsertSavedQueryOutcome, get_by_id, get_by_name,
        mark_run_result, upsert_sql_query,
    },
    types::SavedQuery,
};
use crate::state::AppState;

/// Saved query routes, all behind the login gate and `ProjectPermission::RunQueries`.
pub fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(
            routes::list_saved_queries,
            routes::create_saved_query
        ))
        .routes(routes!(
            routes::get_saved_query,
            routes::update_saved_query,
            routes::delete_saved_query
        ))
}
