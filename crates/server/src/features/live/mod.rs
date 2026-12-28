//! `/ws/app`, the websocket for live updates in the browser. It needs a login and ends with the
//! session.

mod hub;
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

pub use self::hub::Hub;
use self::outbox::Outbox;
use crate::{
    error::ApiError,
    features::accounts::{self, CurrentUser},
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
    user: Result<CurrentUser, ApiError>,
    websocket: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    // Browsers send cookies with websockets from any site, so the origin must be ours.
    if !origin::is_ours(&headers, &state.config) {
        return Err(origin::refusal());
    }
    let user = user?;
    // All are taken before the upgrade and dropped with the closure, however the connection
    // ends, also when the upgrade itself fails.
    let slot = state.app_sockets.take(visitor)?;
    let account_slot = state
        .app_sockets_per_account
        .take(user.id)
        .ok_or_else(|| ApiError::new(StatusCode::TOO_MANY_REQUESTS, "too_many_connections"))?;
    let open = state.connections.token();
    Ok(websocket
        .read_buffer_size(READ_BUFFER_BYTES)
        .max_message_size(MAX_MESSAGE_BYTES)
        .max_frame_size(MAX_MESSAGE_BYTES)
        .on_upgrade(async move |connection| {
            let (outbox, queued) = Outbox::new();
            let subscription = state.live.subscribe(user.id, outbox.clone());
            let shutdown = state.shutdown.clone();
            let ended = accounts::session_ended(state, user.session_id);
            socket::run(connection, outbox, queued, shutdown, ended).await;
            drop((subscription, open, slot, account_slot));
        }))
}
