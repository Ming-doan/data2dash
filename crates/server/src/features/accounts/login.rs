//! Log in, log out, and who is logged in.

use axum::{
    Extension, Json,
    extract::State,
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::AppendHeaders,
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use super::{
    CurrentUser, address, password,
    queries::{self, NewSession},
    session, token,
};
use crate::{
    error::{ApiError, ErrorBody},
    http::client_ip::ClientIp,
    state::AppState,
};

/// Enough to tell one browser from another in the list of sessions.
const USER_AGENT_CHARACTERS: usize = 200;

#[derive(Deserialize, ToSchema)]
pub struct Credentials {
    email: String,
    password: String,
}

#[derive(Serialize, ToSchema)]
pub struct Account {
    id: Uuid,
    email: String,
}

type SetCookie = AppendHeaders<[(header::HeaderName, HeaderValue); 1]>;

fn with_cookie(cookie: HeaderValue) -> SetCookie {
    AppendHeaders([(header::SET_COOKIE, cookie)])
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

    let token = token::generate();
    let user_agent: String = headers
        .get(header::USER_AGENT)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .chars()
        .take(USER_AGENT_CHARACTERS)
        .collect();
    let new_session = NewSession {
        user_id: id,
        password_hash: &password_hash,
        token_hash: &token::hash(&token),
        user_agent: &user_agent,
        lifetime_seconds: session::LIFETIME.as_secs_f64(),
    };
    if !queries::create_session(&state.db, new_session).await? {
        return Err(invalid_credentials());
    }
    let cookie = session::set_cookie(&state.config, &token);
    Ok((with_cookie(cookie), Json(Account { id, email })))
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
    let cookie = session::clear_cookie(&state.config);
    Ok((StatusCode::NO_CONTENT, with_cookie(cookie)))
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
