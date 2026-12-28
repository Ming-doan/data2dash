//! `/ws/app`, the websocket for live updates in the browser. Login comes with accounts (#9);
//! until then it carries only the heartbeat.

mod outbox;
mod socket;

use axum::{
    Extension,
    extract::{State, WebSocketUpgrade},
    http::{HeaderMap, StatusCode},
    response::Response,
    routing::get,
};
use utoipa_axum::router::OpenApiRouter;

use crate::{
    error::ApiError,
    http::{client_ip::ClientIp, origin},
    state::AppState,
};

/// Larger messages from the browser end the connection.
pub const MAX_MESSAGE_BYTES: usize = 64 * 1024;
/// Held for each connection. Browsers send little, so the 128 KiB default would be wasted.
const READ_BUFFER_BYTES: usize = 4 * 1024;

pub fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new().route("/ws/app", get(upgrade))
}

async fn upgrade(
    State(state): State<AppState>,
    Extension(visitor): Extension<ClientIp>,
    headers: HeaderMap,
    websocket: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    // Browsers send cookies with websockets from any site, so the origin must be ours.
    if !origin::is_ours(&headers, &state.config) {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "origin_not_allowed"));
    }
    // Both are taken before the upgrade and dropped with the closure, however the connection
    // ends, also when the upgrade itself fails.
    let slot = state.app_sockets.take(visitor)?;
    let open = state.connections.token();
    Ok(websocket
        .read_buffer_size(READ_BUFFER_BYTES)
        .max_message_size(MAX_MESSAGE_BYTES)
        .max_frame_size(MAX_MESSAGE_BYTES)
        .on_upgrade(async move |connection| {
            socket::run(connection, state.shutdown).await;
            drop((open, slot));
        }))
}
