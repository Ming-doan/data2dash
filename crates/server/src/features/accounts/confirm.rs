//! A change of how an account is entered, and its end, need more than a session cookie. An
//! account with a password gives the password. An account without one has to have logged in
//! within the last minutes.

use std::time::Duration;

use axum::http::StatusCode;

use super::{CurrentUser, password, queries};
use crate::{error::ApiError, http::client_ip::ClientIp, state::AppState};

const FRESH: Duration = Duration::from_secs(10 * 60);

/// Makes sure that the person at the browser is the owner, not only somebody with the session.
/// Returns the hash that the password was checked against, or nothing without a password.
pub(super) async fn confirm_person(
    state: &AppState,
    user: &CurrentUser,
    visitor: ClientIp,
    given: Option<String>,
) -> Result<Option<String>, ApiError> {
    let again = || ApiError::new(StatusCode::FORBIDDEN, "reauthentication_required");
    let Some(hash) = queries::password_of(&state.db, user.id).await? else {
        let fresh =
            queries::session_is_younger(&state.db, user.session_id, FRESH.as_secs_f64()).await?;
        return fresh.then_some(None).ok_or_else(again);
    };
    let wrong = || ApiError::new(StatusCode::BAD_REQUEST, "wrong_password");
    let given = password::normalize(&given.ok_or_else(again)?);
    if given.chars().count() > password::MAX_CHARACTERS {
        return Err(wrong());
    }
    state.accounts.limits.login(&user.email, visitor)?;
    let matches = state
        .accounts
        .passwords
        .matches(given, Some(hash.clone()))
        .await?;
    matches.then_some(Some(hash)).ok_or_else(wrong)
}
