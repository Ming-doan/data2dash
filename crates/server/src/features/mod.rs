//! One folder per feature. `AGENTS.md` says how to add one.

mod about;
pub mod accounts;
pub mod health;
pub mod live;
pub mod runners;

use axum::{Router, middleware::from_extractor_with_state};
use utoipa::OpenApi;
use utoipa_axum::router::OpenApiRouter;

use self::accounts::CurrentUser;
use crate::{error::ErrorBody, state::AppState};

#[derive(OpenApi)]
#[openapi(info(title = "Data2Dash API"), components(schemas(ErrorBody)))]
struct ApiDoc;

/// The routes that a visitor may use without a login. `tests/login_required.rs` lists them.
fn public_routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::with_openapi(ApiDoc::openapi())
        .merge(about::routes())
        .merge(accounts::public_routes())
        // Runners have no login. The gateway authenticates each one itself.
        .merge(runners::routes())
}

/// The routes behind the login. One line per feature.
fn private_routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .merge(accounts::routes())
        .merge(live::routes())
}

/// The routes of all features, with the login in front of the private ones.
pub fn api(state: &AppState) -> Router<AppState> {
    let login = from_extractor_with_state::<CurrentUser, AppState>(state.clone());
    let (public, _) = public_routes().split_for_parts();
    let (private, _) = private_routes().split_for_parts();
    public.merge(private.route_layer(login))
}

pub fn openapi() -> utoipa::openapi::OpenApi {
    public_routes().merge(private_routes()).into_openapi()
}
