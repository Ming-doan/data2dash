//! Public host installer scripts served with this server's public address and pinned runner image.

use axum::{
    extract::State,
    http::{HeaderValue, header::CONTENT_TYPE},
    response::Response,
};
use utoipa_axum::{router::OpenApiRouter, routes};

use crate::state::AppState;

const INSTALL_SH_TEMPLATE: &str = include_str!("install.sh");
const INSTALL_PS1_TEMPLATE: &str = include_str!("install.ps1");

pub fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(install_sh))
        .routes(routes!(install_ps1))
}

fn render(template: &str, state: &AppState) -> Response {
    let body = template
        .replace("__D2D_SERVER_URL__", &state.config.public_origin)
        .replace("__D2D_RUNNER_IMAGE__", &state.config.runner_image);
    let mut response = Response::new(body.into());
    response.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    response
}

/// Shell installer for Linux and macOS.
#[utoipa::path(
    get,
    path = "/install.sh",
    responses((status = OK, content_type = "text/plain; charset=utf-8", body = String))
)]
async fn install_sh(State(state): State<AppState>) -> Response {
    render(INSTALL_SH_TEMPLATE, &state)
}

/// PowerShell installer for Windows.
#[utoipa::path(
    get,
    path = "/install.ps1",
    responses((status = OK, content_type = "text/plain; charset=utf-8", body = String))
)]
async fn install_ps1(State(state): State<AppState>) -> Response {
    render(INSTALL_PS1_TEMPLATE, &state)
}
