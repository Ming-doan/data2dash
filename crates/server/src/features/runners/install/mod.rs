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

/// Native Linux `.deb` and `.rpm` package metadata for systemd installs.
#[derive(Serialize, ToSchema)]
pub struct NativeLinuxGuide {
    /// Package version without leading `v`, for example `0.1.0`.
    pub version: String,
    /// URL of `SHA256SUMS` covering all published packages.
    pub checksums_url: String,
    pub deb_amd64_url: String,
    pub deb_arm64_url: String,
    pub rpm_amd64_url: String,
    pub rpm_arm64_url: String,
    /// GitHub `owner/repo` for `gh attestation verify`, when hosted on GitHub Releases.
    pub attestation_repo: Option<String>,
}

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
    /// Native Linux `.deb`/`.rpm` package download metadata when configured.
    native_linux: Option<NativeLinuxGuide>,
}

/// The commands that install a runner of this server.
#[utoipa::path(
    get,
    path = "/api/v1/runners/install-guide",
    responses((status = OK, body = InstallGuide), (status = "4XX", body = crate::error::ErrorBody)),
)]
pub(super) async fn install_guide(State(state): State<AppState>) -> Json<InstallGuide> {
    let server_url = state.config.public_origin.clone();
    let native_linux = native_linux_guide(&state.config);
    Json(InstallGuide {
        shell: format!("curl -fsSL {server_url}/install.sh | sh"),
        powershell: format!("irm {server_url}/install.ps1 | iex"),
        has_runner_image: state.config.runner_image.is_some(),
        native_linux,
        server_url,
    })
}

fn native_linux_guide(config: &Config) -> Option<NativeLinuxGuide> {
    let base = config.runner_packages_url.as_deref()?;
    let version = config.runner_version.as_deref()?;
    let rpm_version = version.replace('-', "~");
    Some(NativeLinuxGuide {
        version: version.to_owned(),
        checksums_url: format!("{base}/SHA256SUMS"),
        deb_amd64_url: format!("{base}/data2dash-runner_{rpm_version}-1_amd64.deb"),
        deb_arm64_url: format!("{base}/data2dash-runner_{rpm_version}-1_arm64.deb"),
        rpm_amd64_url: format!("{base}/data2dash-runner-{rpm_version}-1.x86_64.rpm"),
        rpm_arm64_url: format!("{base}/data2dash-runner-{rpm_version}-1.aarch64.rpm"),
        attestation_repo: github_repo_from_release_url(base),
    })
}

fn github_repo_from_release_url(url: &str) -> Option<String> {
    let rest = url.strip_prefix("https://github.com/")?;
    let mut parts = rest.split('/');
    let owner = parts.next().filter(|s| !s.is_empty())?;
    let repo = parts.next().filter(|s| !s.is_empty())?;
    let marker_releases = parts.next()?;
    let marker_download = parts.next()?;
    if marker_releases == "releases" && marker_download == "download" {
        Some(format!("{owner}/{repo}"))
    } else {
        None
    }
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
