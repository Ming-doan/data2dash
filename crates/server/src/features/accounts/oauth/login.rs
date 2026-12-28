//! The providers that are on, and the start of a login.

use axum::{
    Json,
    extract::{Path, State},
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::{
    Provider,
    flow::{self, Authorize},
};
use crate::{
    error::{ApiError, ErrorBody},
    features::accounts::session::SetCookie,
    state::AppState,
};

#[derive(Serialize, ToSchema)]
pub struct Providers {
    providers: Vec<Provider>,
}

#[derive(Deserialize, ToSchema)]
pub struct StartLogin {
    /// The path of the web app to open after the login. Default `/`.
    next: Option<String>,
}

/// The providers that are set up. The web app shows a button for each.
#[utoipa::path(
    get,
    path = "/api/v1/auth/providers",
    responses((status = OK, body = Providers)),
)]
pub(in crate::features::accounts) async fn list_providers(
    State(state): State<AppState>,
) -> Json<Providers> {
    Json(Providers {
        providers: state.config.oauth.configured().collect(),
    })
}

/// Starts a login or a registration. The browser has to open the address of the answer.
#[utoipa::path(
    post,
    path = "/api/v1/auth/oauth/{provider}/start",
    params(("provider" = Provider, Path)),
    request_body = StartLogin,
    responses((status = OK, body = Authorize), (status = "4XX", body = ErrorBody)),
)]
pub(in crate::features::accounts) async fn start_login(
    State(state): State<AppState>,
    Path(provider): Path<Provider>,
    Json(body): Json<StartLogin>,
) -> Result<(SetCookie, Json<Authorize>), ApiError> {
    flow::begin(&state, provider, body.next, None).await
}
