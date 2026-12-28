//! One folder per feature. `AGENTS.md` says how to add one.

mod about;
pub mod accounts;
pub mod health;
pub mod live;
pub mod runners;

use utoipa::OpenApi;
use utoipa_axum::router::OpenApiRouter;

use crate::{error::ErrorBody, state::AppState};

#[derive(OpenApi)]
#[openapi(info(title = "Data2Dash API"), components(schemas(ErrorBody)))]
struct ApiDoc;

/// The routes of all features, with their OpenAPI entries. One line per feature.
pub fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::with_openapi(ApiDoc::openapi())
        .merge(about::routes())
        .merge(accounts::routes())
        .merge(live::routes())
        .merge(runners::routes())
}
