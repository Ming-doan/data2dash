//! The runners of the accounts, and `/ws/runner`, where they connect. `docs/protocol.md`
//! describes the messages and `docs/pairing.md` how a runner proves who it is.

mod agent;
mod attempts;
mod auth;
mod error;
mod install;
mod pairing;
mod queries;
mod registry;
mod routes;
mod session;
mod socket;

use std::time::Duration;

use axum::{
    Extension,
    extract::{State, WebSocketUpgrade},
    http::{HeaderMap, header::ORIGIN},
    response::Response,
    routing::get,
};
use data2dash_protocol::limits::MAX_FRAME_BYTES;
use utoipa_axum::{router::OpenApiRouter, routes};

pub use self::{
    auth::{AuthError, Authenticated, RunnerAuth, RunnerIdentity, Sighting},
    pairing::PairedRunners,
    registry::Runners,
};
use crate::{
    error::ApiError,
    http::{client_ip::ClientIp, origin, rate_limit},
    state::AppState,
};

/// Held for each connection. It grows while a larger message arrives.
const BUFFER_BYTES: usize = 16 * 1024;
/// Each visitor address may make this many codes at once, then one every six seconds.
const CODES_BURST: u32 = 20;
const CODES_REPLENISH: Duration = Duration::from_secs(6);
/// Each visitor address may ask runners about their AI programs this often at once, then every
/// three seconds.
const STATUS_BURST: u32 = 20;
const STATUS_REPLENISH: Duration = Duration::from_secs(3);

/// The websocket of the runners and the public host installer scripts.
pub fn public_routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .route("/ws/runner", get(upgrade))
        .merge(install::routes())
}

/// The routes that need a login.
pub fn routes() -> OpenApiRouter<AppState> {
    let new_codes = OpenApiRouter::new()
        .routes(routes!(routes::create_runner))
        .routes(routes!(routes::renew_pairing_code))
        .layer(rate_limit::per_client(CODES_REPLENISH, CODES_BURST));

    let agent_status = OpenApiRouter::new()
        .routes(routes!(agent::runner_agent))
        .layer(rate_limit::per_client(STATUS_REPLENISH, STATUS_BURST));

    OpenApiRouter::new()
        .routes(routes!(install::install_guide))
        .routes(routes!(routes::list_runners))
        .routes(routes!(routes::rename_runner, routes::revoke_runner))
        .merge(new_codes)
        .merge(agent_status)
}

async fn upgrade(
    State(state): State<AppState>,
    Extension(address): Extension<ClientIp>,
    headers: HeaderMap,
    websocket: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    // Browsers always send it and runners never do. Otherwise any web page could let its visitors
    // try pairing codes from their addresses.
    if headers.contains_key(ORIGIN) {
        return Err(origin::refusal());
    }
    // Both are taken before the upgrade and dropped with the closure, however the connection
    // ends, also when the upgrade itself fails.
    let slot = state.runner_sockets.take(address)?;
    let open = state.connections.token();
    Ok(websocket
        .read_buffer_size(BUFFER_BYTES)
        .write_buffer_size(BUFFER_BYTES)
        .max_message_size(MAX_FRAME_BYTES)
        .max_frame_size(MAX_FRAME_BYTES)
        .on_upgrade(async move |connection| {
            session::run(socket::transport(connection), address, &state).await;
            drop((open, slot));
        }))
}
