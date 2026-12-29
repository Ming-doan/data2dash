//! Runner lifecycle requests sent from the runner to the platform server.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{Never, Request};

/// Asks the platform server to revoke the authenticated runner itself.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct RevokeSelf;

impl Request for RevokeSelf {
    const KIND: &'static str = "runners.revoke";
    type Event = Never;
    type Answer = ();

    fn idempotency_key(&self) -> Option<Uuid> {
        None
    }
}
