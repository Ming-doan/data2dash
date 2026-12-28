//! Log in, log out, and who is logged in.

use axum::{
    Extension, Json,
    extract::State,
    http::{HeaderMap, StatusCode},
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use super::{
    CurrentUser, address, password, queries,
    session::{self, Proof, SetCookie},
    token,
};
use crate::{
    error::{ApiError, ErrorBody},
    http::client_ip::ClientIp,
    state::AppState,
};

#[derive(Deserialize, ToSchema)]
pub struct Credentials {
    email: String,
    password: String,
}

#[derive(Serialize, ToSchema)]
pub struct Account {
    pub(super) id: Uuid,
    pub(super) email: String,
}

/// One answer for a wrong password, an unknown address and an unconfirmed account.
fn invalid_credentials() -> ApiError {
    ApiError::new(StatusCode::UNAUTHORIZED, "invalid_credentials")
}

/// Starts a session and sets its cookie.
#[utoipa::path(
    post,
    path = "/api/v1/auth/login",
    request_body = Credentials,
    responses((status = OK, body = Account), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn login(
    State(state): State<AppState>,
    Extension(visitor): Extension<ClientIp>,
    headers: HeaderMap,
    Json(body): Json<Credentials>,
) -> Result<(SetCookie, Json<Account>), ApiError> {
    let email = address::normalize(&body.email).ok_or_else(invalid_credentials)?;
    let password = password::normalize(&body.password);
    if password.chars().count() > password::MAX_CHARACTERS {
        return Err(invalid_credentials());
    }
    state.accounts.limits.login(&email, visitor)?;

    let account = queries::find_account(&state.db, &email).await?;
    let (id, password_hash) = account.map_or((None, None), |a| (Some(a.id), a.password_hash));
    let matches = state
        .accounts
        .passwords
        .matches(password, password_hash.clone())
        .await?;
    let (true, Some(id), Some(password_hash)) = (matches, id, password_hash) else {
        return Err(invalid_credentials());
    };

    let proof = Proof::Password(&password_hash);
    let cookie = session::start(&state.db, &state.config, &headers, id, proof)
        .await?
        .ok_or_else(invalid_credentials)?;
    Ok((cookie, Json(Account { id, email })))
}

/// Ends the session of the cookie. Without one there is nothing to do.
#[utoipa::path(
    post,
    path = "/api/v1/auth/logout",
    responses((status = NO_CONTENT), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn logout(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<(StatusCode, SetCookie), ApiError> {
    if let Some(token) = session::token_from(&headers, &state.config) {
        let ended = queries::delete_session_by_token(&state.db, &token::hash(token)).await?;
        state.accounts.session_ends.announce(ended);
    }
    let cookie = session::with_cookie(session::clear_cookie(&state.config));
    Ok((StatusCode::NO_CONTENT, cookie))
}

/// The logged-in account.
#[utoipa::path(
    get,
    path = "/api/v1/auth/me",
    responses((status = OK, body = Account), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn me(user: CurrentUser) -> Json<Account> {
    Json(Account {
        id: user.id,
        email: user.email,
    })
}
