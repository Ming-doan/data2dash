//! One trip to a provider and back.
//!
//! The browser gets a random secret in a cookie, and the provider gets its hash as `state`. So a
//! callback counts only in the browser that started it, and a callback address that leaks is of
//! no use elsewhere. The row of the trip is deleted by the first callback that fits.

use std::time::Duration;

use axum::{
    Json,
    http::{HeaderMap, HeaderValue, StatusCode},
};
use serde::Serialize;
use utoipa::ToSchema;
use uuid::Uuid;

use super::{
    Provider,
    queries::{self, Flow},
};
use crate::{
    error::ApiError,
    features::accounts::{
        session::{self, SetCookie},
        token,
    },
    state::AppState,
};

const LIFETIME: Duration = Duration::from_secs(10 * 60);
const COOKIE: &str = "d2d_oauth";
const MAX_PATH_BYTES: usize = 200;

/// Where the browser has to go next.
#[derive(Serialize, ToSchema)]
pub struct Authorize {
    url: String,
}

/// A page of our own web app. It is put behind our origin, so it cannot lead elsewhere.
fn next_path(next: Option<String>) -> Result<String, ApiError> {
    let next = next.unwrap_or_else(|| "/app".into());
    let is_path = next.starts_with('/')
        && next.len() <= MAX_PATH_BYTES
        && next.bytes().all(|byte| byte.is_ascii_graphic());
    is_path
        .then_some(next)
        .ok_or_else(|| ApiError::from_status(StatusCode::BAD_REQUEST))
}

pub async fn begin(
    state: &AppState,
    provider: Provider,
    next: Option<String>,
    link_session_id: Option<Uuid>,
) -> Result<(SetCookie, Json<Authorize>), ApiError> {
    let client = state
        .config
        .oauth
        .get(provider)
        .ok_or_else(|| ApiError::from_status(StatusCode::NOT_FOUND))?;
    let next_path = next_path(next)?;
    let secret = token::generate();
    let state_hash = token::hash(&secret);
    let authorization = state.accounts.providers.authorization(
        provider,
        client,
        &state.config.public_origin,
        token::hex(&state_hash),
    )?;
    let flow = Flow {
        pkce_verifier: authorization.pkce_verifier,
        next_path,
        link_session_id,
    };
    queries::add_flow(
        &state.db,
        &state_hash,
        provider.name(),
        flow,
        LIFETIME.as_secs_f64(),
    )
    .await?;
    let cookie = session::cookie(&state.config, COOKIE, &secret, LIFETIME.as_secs());
    let answer = Authorize {
        url: authorization.url,
    };
    Ok((session::with_cookie(cookie), Json(answer)))
}

/// The trip that this browser started and that `returned_state` belongs to. It is gone after
/// this call.
pub async fn take(
    state: &AppState,
    provider: Provider,
    headers: &HeaderMap,
    returned_state: Option<&str>,
) -> Result<Flow, ApiError> {
    let invalid = || ApiError::new(StatusCode::BAD_REQUEST, "oauth_state_invalid");
    let secret = session::read_cookie(headers, &state.config, COOKIE).ok_or_else(invalid)?;
    let state_hash = token::hash(secret);
    if returned_state != Some(token::hex(&state_hash).as_str()) {
        return Err(invalid());
    }
    queries::take_flow(&state.db, &state_hash, provider.name())
        .await?
        .ok_or_else(invalid)
}

pub fn clear_cookie(state: &AppState) -> HeaderValue {
    session::cookie(&state.config, COOKIE, "", 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_path_of_our_own_app_is_a_next_page() {
        assert_eq!(next_path(None).unwrap(), "/app");
        let kept = "/settings?tab=personal#logins";
        assert_eq!(next_path(Some(kept.into())).unwrap(), kept);

        for next in [
            "",
            "settings",
            "https://evil.example.com",
            "javascript:alert(1)",
            "/a b",
            "/\t/evil.example.com",
            "/x\r\nSet-Cookie: a=b",
            "/đ",
            &"/a".repeat(101),
        ] {
            assert!(next_path(Some(next.into())).is_err(), "{next:?}");
        }
    }
}
