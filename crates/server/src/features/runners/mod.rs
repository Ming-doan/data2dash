//! `/ws/runner`, where runners connect. `docs/protocol.md` describes the messages.

mod auth;
mod error;
mod registry;
mod session;
mod socket;

use axum::{
    Extension,
    extract::{State, WebSocketUpgrade},
    response::Response,
    routing::get,
};
use data2dash_protocol::limits::MAX_FRAME_BYTES;
use utoipa_axum::router::OpenApiRouter;

pub use self::{
    auth::{AuthError, RefuseAll, RunnerAuth, RunnerIdentity},
    registry::Runners,
};
use crate::{error::ApiError, http::client_ip::ClientIp, state::AppState};

/// Held for each connection. It grows while a larger message arrives.
const BUFFER_BYTES: usize = 16 * 1024;

pub fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new().route("/ws/runner", get(upgrade))
}

async fn upgrade(
    State(state): State<AppState>,
    Extension(address): Extension<ClientIp>,
    websocket: WebSocketUpgrade,
) -> Result<Response, ApiError> {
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
            session::run(socket::transport(connection), &state).await;
            drop((open, slot));
        }))
}
