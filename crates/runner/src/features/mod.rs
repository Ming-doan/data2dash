//! One folder per feature. `docs/protocol.md` says how to add a request kind.

use data2dash_protocol::Handlers;

/// The handlers of all features. One line per feature: `.merge(<name>::handlers(..))`.
pub fn handlers() -> Handlers {
    Handlers::new()
}
