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
    settings::{LanguagePreference, ThemePreference},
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
    #[schema(required)]
    pub(super) display_name: Option<String>,
    /// `null` until the account has a choice.
    #[schema(required)]
    pub(super) language: Option<LanguagePreference>,
    /// `null` until the account has a choice.
    #[schema(required)]
    pub(super) theme: Option<ThemePreference>,
}

impl From<CurrentUser> for Account {
    fn from(user: CurrentUser) -> Self {
        Self {
            id: user.id,
            email: user.email,
            display_name: user.display_name,
            language: user.language,
            theme: user.theme,
        }
    }
}

impl From<queries::AccountSettingsRow> for Account {
    fn from(row: queries::AccountSettingsRow) -> Self {
        Self {
            id: row.id,
            email: row.email,
            display_name: row.display_name,
            language: row
                .language
                .as_deref()
                .and_then(LanguagePreference::from_db),
            theme: row.theme.as_deref().and_then(ThemePreference::from_db),
        }
    }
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
    let Some(account) = account else {
        let _ = state.accounts.passwords.matches(password, None).await?;
        return Err(invalid_credentials());
    };
    let matches = state
        .accounts
        .passwords
        .matches(password, account.password_hash.clone())
        .await?;
    let (true, Some(password_hash)) = (matches, account.password_hash) else {
        return Err(invalid_credentials());
    };

    let proof = Proof::Password(&password_hash);
    let cookie = session::start(&state.db, &state.config, &headers, account.id, proof)
        .await?
        .ok_or_else(invalid_credentials)?;
    Ok((
        cookie,
        Json(Account {
            id: account.id,
            email,
            display_name: account.display_name,
            language: account
                .language
                .as_deref()
                .and_then(LanguagePreference::from_db),
            theme: account.theme.as_deref().and_then(ThemePreference::from_db),
        }),
    ))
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
    Json(Account::from(user))
}
