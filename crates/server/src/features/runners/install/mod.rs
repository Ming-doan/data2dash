//! The public installers for runners, with the address of this server and the runner image that
//! belongs to its version.

use std::fmt::Write as _;

use axum::{
    Json,
    extract::State,
    http::header::CONTENT_TYPE,
    response::{IntoResponse, Response},
};
use serde::Serialize;
use sha2::{Digest, Sha256};
use utoipa::ToSchema;
use utoipa_axum::{router::OpenApiRouter, routes};

use crate::{config::Config, state::AppState};

const SHELL: &str = include_str!("install.sh");
const SHELL_COMMAND: &str = include_str!("data2dash.sh");
const POWERSHELL: &str = include_str!("install.ps1");
const POWERSHELL_COMMAND: &str = include_str!("data2dash.ps1");

/// What the app shows to somebody who installs a runner.
#[derive(Serialize, ToSchema)]
pub struct InstallGuide {
    /// The public address of this server.
    server_url: String,
    /// The line for Linux and macOS.
    #[schema(example = "curl -fsSL https://data.example.com/install.sh | sh")]
    shell: String,
    /// The line for PowerShell on Windows.
    #[schema(example = "irm https://data.example.com/install.ps1 | iex")]
    powershell: String,
    /// Without an image both installers stop. The operator sets `D2D_RUNNER_IMAGE`.
    has_runner_image: bool,
}

/// The commands that install a runner of this server.
#[utoipa::path(
    get,
    path = "/api/v1/runners/install-guide",
    responses((status = OK, body = InstallGuide), (status = "4XX", body = crate::error::ErrorBody)),
)]
pub(super) async fn install_guide(State(state): State<AppState>) -> Json<InstallGuide> {
    let server_url = state.config.public_origin.clone();
    Json(InstallGuide {
        shell: format!("curl -fsSL {server_url}/install.sh | sh"),
        powershell: format!("irm {server_url}/install.ps1 | iex"),
        has_runner_image: state.config.runner_image.is_some(),
        server_url,
    })
}

pub fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(install_sh))
        .routes(routes!(install_sh_sha256))
        .routes(routes!(install_ps1))
        .routes(routes!(install_ps1_sha256))
}

fn render(installer: &str, command: &str, config: &Config) -> String {
    let image = config.runner_image.as_deref().unwrap_or_default();
    installer
        .replace("__D2D_SERVER_URL__", &config.public_origin)
        .replace("__D2D_RUNNER_IMAGE__", image)
        .replace("__D2D_COMMAND__", command.trim_end())
}

fn shell(config: &Config) -> String {
    render(SHELL, SHELL_COMMAND, config)
}

fn powershell(config: &Config) -> String {
    render(POWERSHELL, POWERSHELL_COMMAND, config)
}

/// The format of `sha256sum`, so that `sha256sum --check` reads it.
fn checksum(text: &str, name: &str) -> String {
    let mut line = String::new();
    for byte in Sha256::digest(text) {
        let _ = write!(line, "{byte:02x}");
    }
    line + "  " + name + "\n"
}

fn plain(text: String) -> Response {
    ([(CONTENT_TYPE, "text/plain; charset=utf-8")], text).into_response()
}

/// The installer for Linux and macOS.
#[utoipa::path(
    get,
    path = "/install.sh",
    responses((status = OK, content_type = "text/plain; charset=utf-8", body = String))
)]
async fn install_sh(State(state): State<AppState>) -> Response {
    plain(shell(&state.config))
}

/// The SHA-256 checksum of `/install.sh`.
#[utoipa::path(
    get,
    path = "/install.sh.sha256",
    responses((status = OK, content_type = "text/plain; charset=utf-8", body = String))
)]
async fn install_sh_sha256(State(state): State<AppState>) -> Response {
    plain(checksum(&shell(&state.config), "install.sh"))
}

/// The installer for Windows.
#[utoipa::path(
    get,
    path = "/install.ps1",
    responses((status = OK, content_type = "text/plain; charset=utf-8", body = String))
)]
async fn install_ps1(State(state): State<AppState>) -> Response {
    plain(powershell(&state.config))
}

/// The SHA-256 checksum of `/install.ps1`.
#[utoipa::path(
    get,
    path = "/install.ps1.sha256",
    responses((status = OK, content_type = "text/plain; charset=utf-8", body = String))
)]
async fn install_ps1_sha256(State(state): State<AppState>) -> Response {
    plain(checksum(&powershell(&state.config), "install.ps1"))
}
