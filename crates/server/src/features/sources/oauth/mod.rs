//! Shared OAuth helper for data sources (Google Sheets, and future Excel Online / CRM sources).
//! The server exchanges codes and refreshes tokens with its client secret, seals the tokens for
//! the project's runner, and never stores or logs any provider token.

mod gateway;
mod queries;
pub mod routes;
mod seal;

use std::{num::NonZeroU32, sync::Arc, time::Duration};

use axum::{
    extract::{FromRequestParts, Path},
    http::{StatusCode, request::Parts},
};
use governor::{DefaultKeyedRateLimiter, Quota, RateLimiter};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::error::ApiError;

pub use gateway::{RefreshFailure, SourceOAuthGateway};
pub use queries::refresh_source_owner;
pub use seal::{compute_refresh_binding, verify_refresh_binding};

const REFRESH_BURST: u32 = 10;
const REFRESH_REPLENISH: Duration = Duration::from_secs(6);

/// Per-runner rate limit for `/ws/runner` OAuth token refreshes.
#[derive(Clone)]
pub struct OAuthRefreshLimits(Arc<DefaultKeyedRateLimiter<Uuid>>);

impl OAuthRefreshLimits {
    pub fn new() -> Self {
        let burst = NonZeroU32::new(REFRESH_BURST).expect("burst is non-zero");
        let quota = Quota::with_period(REFRESH_REPLENISH)
            .expect("replenish period is non-zero")
            .allow_burst(burst);
        let limiter = Arc::new(RateLimiter::keyed(quota));
        if tokio::runtime::Handle::try_current().is_ok() {
            let weak = Arc::downgrade(&limiter);
            tokio::spawn(async move {
                let mut ticks = tokio::time::interval(Duration::from_secs(60));
                loop {
                    ticks.tick().await;
                    let Some(limiter) = weak.upgrade() else {
                        break;
                    };
                    limiter.retain_recent();
                    limiter.shrink_to_fit();
                }
            });
        }
        Self(limiter)
    }

    pub fn take(&self, runner_id: Uuid) -> bool {
        self.0.check_key(&runner_id).is_ok()
    }
}

impl Default for OAuthRefreshLimits {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum SourceOAuthProvider {
    Google,
}

impl SourceOAuthProvider {
    const ALL: [Self; 1] = [Self::Google];

    pub fn name(self) -> &'static str {
        match self {
            Self::Google => "google",
        }
    }

    pub fn named(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|provider| provider.name() == name)
    }

    pub fn supports_kind(self, kind: &str) -> bool {
        match self {
            Self::Google => kind == "google_sheets",
        }
    }
}

impl<S: Send + Sync> FromRequestParts<S> for SourceOAuthProvider {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, ApiError> {
        let name = Path::<String>::from_request_parts(parts, state).await;
        name.ok()
            .and_then(|Path(name)| Self::named(&name))
            .ok_or_else(|| ApiError::from_status(StatusCode::NOT_FOUND))
    }
}
