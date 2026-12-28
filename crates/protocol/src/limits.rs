//! Limits of the contract. Both sides hold them, so a change needs a new protocol version.

use std::time::Duration;

/// One JSON message.
pub const MAX_TEXT_BYTES: usize = 256 * 1024;
/// One binary frame with its header. Transports must refuse anything larger.
pub const MAX_FRAME_BYTES: usize = 1024 * 1024;
/// Unread events and data of one request, in each direction.
pub const WINDOW_BYTES: usize = 2 * 1024 * 1024;
/// The least that an event or a piece of data takes from the window. It limits their number.
pub const MIN_ITEM_COST: usize = 1024;
/// Requests that one side may have open at the other.
pub const MAX_OPEN_REQUESTS: usize = 64;
/// A longer time limit of a request is cut to this.
pub const MAX_TIMEOUT: Duration = Duration::from_secs(60 * 60);
/// Messages with proof of identity that each side may send.
pub const MAX_AUTH_MESSAGES: usize = 8;
/// From the open websocket to `welcome`.
pub const HANDSHAKE_LIMIT: Duration = Duration::from_secs(10);

/// Unread data of all requests of one connection. Over it, the slowest reader loses its request.
pub(crate) const MAX_UNREAD_BYTES: usize = 16 * 1024 * 1024;
/// Data is cut into pieces of this size, so that small messages do not wait long behind it.
pub(crate) const PIECE_BYTES: usize = 256 * 1024;
/// Read data that is not reported yet.
pub(crate) const CREDIT_STEP: usize = WINDOW_BYTES / 4;
/// How long a cancelled handler may clean up before it is dropped.
pub(crate) const CANCEL_GRACE: Duration = Duration::from_secs(1);

// Otherwise a sender could wait for credit that the receiver holds back.
const _: () = assert!(WINDOW_BYTES - CREDIT_STEP >= MAX_FRAME_BYTES);

/// What one event or piece of data takes from the window.
pub(crate) fn cost(bytes: usize) -> usize {
    bytes.max(MIN_ITEM_COST)
}

/// How often a side says that it is there, and how long it waits for the other.
#[derive(Clone, Copy, Debug)]
pub struct Timing {
    pub heartbeat: Duration,
    pub silence: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            heartbeat: Duration::from_secs(25),
            silence: Duration::from_secs(60),
        }
    }
}
