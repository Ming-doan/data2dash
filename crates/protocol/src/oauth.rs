//! OAuth token renewal over the runner-server channel. The server keeps the client secret and
//! stores neither token; the runner sends the renewal token and gets a fresh access token back.

use std::fmt;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::request::{Never, Request};

/// Sent by a runner to the server to exchange a refresh token for a fresh access token.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefreshOAuthToken {
    pub source_id: Uuid,
    pub provider: String,
    pub refresh_token: String,
    #[serde(default)]
    pub binding: String,
}

impl fmt::Debug for RefreshOAuthToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RefreshOAuthToken")
            .field("source_id", &self.source_id)
            .field("provider", &self.provider)
            .field("refresh_token", &"[REDACTED]")
            .field("binding", &"[REDACTED]")
            .finish()
    }
}

/// Fresh token returned by the server without being stored or logged.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefreshOAuthTokenAnswer {
    pub access_token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binding: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_in: Option<u64>,
}

impl fmt::Debug for RefreshOAuthTokenAnswer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RefreshOAuthTokenAnswer")
            .field("access_token", &"[REDACTED]")
            .field(
                "refresh_token",
                &self.refresh_token.as_ref().map(|_| "[REDACTED]"),
            )
            .field("binding", &self.binding.as_ref().map(|_| "[REDACTED]"))
            .field("expires_in", &self.expires_in)
            .finish()
    }
}

impl Request for RefreshOAuthToken {
    const KIND: &'static str = "oauth.refresh";
    type Event = Never;
    type Answer = RefreshOAuthTokenAnswer;

    fn idempotency_key(&self) -> Option<Uuid> {
        None
    }
}
