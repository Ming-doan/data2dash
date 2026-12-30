//! Data sources, catalog metadata, background schema discovery, and secret deletion queue.

mod catalog_stream;
mod deletions;
mod discovery;
mod oauth;
mod queries;
mod routes;
mod rows;
mod search;
mod selection;
mod types;

use std::time::Duration;

use utoipa_axum::{router::OpenApiRouter, routes};

pub use self::{
    deletions::{delete_secrets_of_account, flush_one_deletion, flush_pending_deletions},
    discovery::Sources,
    oauth::{
        OAuthRefreshLimits, RefreshFailure, SourceOAuthGateway, SourceOAuthProvider,
        compute_refresh_binding, refresh_source_owner, verify_refresh_binding,
    },
    queries::{fail_interrupted_discoveries, held_secrets, lock_runners},
};
pub(crate) use self::{
    queries::{find_source, project_runner, runner_owned_and_paired},
    routes::require_project_runner,
    types::ErrorPositionDto,
};
use crate::{http::rate_limit, state::AppState};

/// Each visitor address may read this many pages of rows at once, then one a second.
const ROWS_BURST: u32 = 30;
const ROWS_REPLENISH: Duration = Duration::from_secs(1);

pub fn public_routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new().routes(routes!(oauth::routes::source_oauth_callback))
}

/// Source and catalog routes, all behind the login gate and `require_project_access`.
pub fn routes() -> OpenApiRouter<AppState> {
    // Each page is a query on the database of the user.
    let rows = OpenApiRouter::new()
        .routes(routes!(rows::preview_rows))
        .layer(rate_limit::per_client(ROWS_REPLENISH, ROWS_BURST));

    OpenApiRouter::new()
        .merge(rows)
        .routes(routes!(oauth::routes::get_oauth_config))
        .routes(routes!(oauth::routes::start_source_oauth))
        .routes(routes!(search::search_catalog))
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
        .routes(routes!(routes::get_table, routes::update_table_description))
        .routes(routes!(routes::update_column_description))
}
