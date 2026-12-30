//! One folder per feature. `AGENTS.md` says how to add one.

mod about;
pub mod accounts;
pub(crate) mod agent_tools;
pub mod chats;
mod files;
pub mod health;
pub mod live;
pub mod members;
pub mod projects;
pub mod queries;
pub mod runners;
pub mod saved_queries;
pub mod sources;

use std::sync::Arc;

use axum::{
    Router,
    extract::{FromRequestParts, MatchedPath, Request, State},
    http::{Method, StatusCode},
    middleware::{Next, from_fn_with_state},
    response::Response,
};
use utoipa::{OpenApi, openapi::OpenApi as Document};
use utoipa_axum::router::OpenApiRouter;

use self::accounts::CurrentUser;
use crate::{
    error::{ApiError, ErrorBody},
    state::AppState,
};

#[derive(OpenApi)]
#[openapi(
    info(title = "Data2Dash API"),
    components(schemas(ErrorBody, sources::SourceOAuthProvider))
)]
struct ApiDoc;

/// The websockets that need no login. The OpenAPI document cannot list them.
pub const PUBLIC_WEBSOCKETS: &[&str] = &["/ws/runner"];

/// The routes that a visitor may use without a login. `tests/login_required.rs` lists them.
fn public_routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::with_openapi(ApiDoc::openapi())
        .merge(about::routes())
        .merge(accounts::public_routes())
        .merge(runners::public_routes())
        .merge(sources::public_routes())
}

/// The routes behind the login. One line per feature.
fn private_routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .merge(accounts::routes())
        .merge(chats::routes())
        .merge(files::routes())
        .merge(live::routes())
        .merge(members::routes())
        .merge(projects::routes())
        .merge(queries::routes())
        .merge(runners::routes())
        .merge(saved_queries::routes())
        .merge(sources::routes())
}

/// The routes of all features, with the login in front of the private ones.
pub fn api(state: &AppState) -> Router<AppState> {
    guard(state, public_routes(), private_routes())
}

/// Puts the login in front of every route, except the operations in the OpenAPI document of
/// `public` and `PUBLIC_WEBSOCKETS`. So a route that is in neither is private, also among the
/// public ones.
pub fn guard(
    state: &AppState,
    public: OpenApiRouter<AppState>,
    private: OpenApiRouter<AppState>,
) -> Router<AppState> {
    let (public, open) = public.split_for_parts();
    let (private, _) = private.split_for_parts();
    let login = from_fn_with_state((state.clone(), Arc::new(open)), require_login);
    public
        .merge(private)
        .route_layer(login)
        // Set after the layer: a method that no route has stays `405`, and runs no code of ours.
        .method_not_allowed_fallback(async || StatusCode::METHOD_NOT_ALLOWED)
}

async fn require_login(
    State((state, open)): State<(AppState, Arc<Document>)>,
    request: Request,
    next: Next,
) -> Result<Response, ApiError> {
    let (mut parts, body) = request.into_parts();
    let path = parts.extensions.get::<MatchedPath>();
    if !path.is_some_and(|path| is_public(&open, &parts.method, path.as_str())) {
        // The user stays with the request, for the handler that asks for it.
        CurrentUser::from_request_parts(&mut parts, &state).await?;
    }
    Ok(next.run(Request::from_parts(parts, body)).await)
}

fn is_public(open: &Document, method: &Method, path: &str) -> bool {
    if PUBLIC_WEBSOCKETS.contains(&path) {
        return matches!(*method, Method::GET | Method::HEAD);
    }
    let Some(item) = open.paths.paths.get(path) else {
        return false;
    };
    let operation = match *method {
        // A `HEAD` request is served by the handler of `GET`.
        Method::GET | Method::HEAD => &item.get,
        Method::POST => &item.post,
        Method::PUT => &item.put,
        Method::PATCH => &item.patch,
        Method::DELETE => &item.delete,
        _ => return false,
    };
    operation.is_some()
}

pub fn openapi() -> Document {
    public_routes().merge(private_routes()).into_openapi()
}
