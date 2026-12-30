//! Data sources, catalog metadata, background schema discovery, and secret deletion queue.

mod catalog_stream;
mod deletions;
mod discovery;
mod queries;
mod routes;
mod selection;
mod types;

use utoipa_axum::{router::OpenApiRouter, routes};

pub use self::{
    deletions::{delete_secrets_of_account, flush_one_deletion, flush_pending_deletions},
    discovery::Sources,
    queries::{fail_interrupted_discoveries, held_secrets, lock_runners},
};
pub(crate) use self::{
    queries::{find_source, project_runner, runner_owned_and_paired},
    routes::require_project_runner,
    types::ErrorPositionDto,
};
use crate::state::AppState;

/// Source and catalog routes, all behind the login gate and `require_project_access`.
pub fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(routes::list_connectors))
        .routes(routes!(routes::list_import_files))
        .routes(routes!(routes::test_transient_source))
        .routes(routes!(routes::list_sources, routes::create_source))
        .routes(routes!(
            routes::get_source,
            routes::update_source,
            routes::delete_source
        ))
        .routes(routes!(routes::test_saved_source))
        .routes(routes!(routes::refresh_source))
        .routes(routes!(selection::get_selection, selection::put_selection))
        .routes(routes!(routes::list_schemas))
        .routes(routes!(routes::list_tables))
        .routes(routes!(routes::list_columns))
        .routes(routes!(routes::update_table_description))
        .routes(routes!(routes::update_column_description))
}
