//! 1:1 dashboard/chat sessions, turn queuing, sequenced streaming, and stored results.

mod deletions;
mod queries;
mod routes;
mod state;
mod turns;
mod types;

use std::time::Duration;

use utoipa_axum::{router::OpenApiRouter, routes};

pub use self::{
    deletions::{flush_one_deletion, flush_pending_deletions},
    queries::fail_interrupted_turns,
    state::ChatTurns,
};
use crate::{http::rate_limit, state::AppState};

/// Each visitor address may send this many chat messages at once, then one every second.
const MESSAGE_BURST: u32 = 20;
const MESSAGE_REPLENISH: Duration = Duration::from_secs(1);

pub fn routes() -> OpenApiRouter<AppState> {
    let send_message = OpenApiRouter::new()
        .routes(routes!(routes::send_message))
        .layer(rate_limit::per_client(MESSAGE_REPLENISH, MESSAGE_BURST));

    OpenApiRouter::new()
        .merge(send_message)
        .routes(routes!(routes::list_chats, routes::create_chat))
        .routes(routes!(routes::get_chat, routes::delete_chat))
        .routes(routes!(routes::cancel_or_dequeue_turn))
        .routes(routes!(routes::retry_turn))
        .routes(routes!(routes::list_turn_events))
        .routes(routes!(routes::get_chat_result))
}
