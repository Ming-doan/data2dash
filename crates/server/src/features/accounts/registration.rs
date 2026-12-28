//! Register with an email address, then prove that it is yours and choose a password.
//!
//! No password is taken before the address is proven. So whoever registers an address of
//! somebody else, however often, gets no way into the account.

use std::time::Duration;

use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode},
};
use serde::Deserialize;
use utoipa::ToSchema;
use uuid::Uuid;

use super::{
    address,
    login::Account,
    messages::{self, Notice},
    password,
    queries::{self, Purpose},
    session::{self, Proof, SetCookie},
    token,
};
use crate::{
    error::{ApiError, ErrorBody},
    mail::Language,
    state::AppState,
};

const CONFIRMATION_LIFETIME: Duration = Duration::from_secs(24 * 60 * 60);

#[derive(Deserialize, ToSchema)]
pub struct EmailAddress {
    email: String,
}

impl EmailAddress {
    pub(super) fn normalized(&self) -> Result<String, ApiError> {
        address::normalize(&self.email)
            .ok_or_else(|| ApiError::new(StatusCode::BAD_REQUEST, "invalid_email"))
    }
}

/// The token from a link in an email, and the new password.
#[derive(Deserialize, ToSchema)]
pub struct TokenAndPassword {
    pub(super) token: String,
    pub(super) password: String,
}

/// Emails a link that creates the account. The answer is the same when the address has an
/// account or may not register.
#[utoipa::path(
    post,
    path = "/api/v1/auth/register",
    request_body = EmailAddress,
    responses((status = ACCEPTED), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn register(
    State(state): State<AppState>,
    language: Language,
    Json(body): Json<EmailAddress>,
) -> Result<StatusCode, ApiError> {
    let email = body.normalized()?;
    state.accounts.limits.registration_email(&email)?;

    // Everything that depends on the account happens after the answer, so that its time tells
    // nothing. The same is true for the other requests that only take an address.
    state.connections.clone().spawn(async move {
        if let Err(error) = sign_up(&state, &email, language).await {
            tracing::error!(%error, "a registration failed");
        }
    });
    Ok(StatusCode::ACCEPTED)
}

async fn sign_up(state: &AppState, email: &str, language: Language) -> Result<(), sqlx::Error> {
    let account = queries::find_account(&state.db, email).await?;
    if account.is_some_and(|account| account.confirmed) {
        let link = format!("{}/login", state.config.public_origin);
        let letter = messages::letter(language, Notice::AlreadyRegistered(&link));
        state.mailer.send(email, letter).await;
    } else if state.config.signup.allows(email) {
        let user_id = queries::create_account(&state.db, email).await?;
        send_confirmation(state, user_id, email, language).await?;
    }
    Ok(())
}

pub(super) async fn send_confirmation(
    state: &AppState,
    user_id: Uuid,
    email: &str,
    language: Language,
) -> Result<(), sqlx::Error> {
    let token = token::generate();
    queries::add_token(
        &state.db,
        &token::hash(&token),
        user_id,
        Purpose::Confirm,
        CONFIRMATION_LIFETIME.as_secs_f64(),
    )
    .await?;
    // After `#`, a browser does not send the token to any server, so it reaches no log.
    let link = format!("{}/verify#token={token}", state.config.public_origin);
    let letter = messages::letter(language, Notice::Confirm(&link));
    state.mailer.send(email, letter).await;
    Ok(())
}

/// Confirms the address with the token of the link, sets the password and logs in.
#[utoipa::path(
    post,
    path = "/api/v1/auth/verify",
    request_body = TokenAndPassword,
    responses((status = OK, body = Account), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn verify_email(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<TokenAndPassword>,
) -> Result<(SetCookie, Json<Account>), ApiError> {
    // Before the link is used, so that a refused password does not cost it.
    let password = password::accept(&body.password)?;
    let password_hash = state.accounts.passwords.hash(password).await?;
    let token_hash = token::hash(&body.token);

    let mut tx = state.db.begin().await?;
    let id = queries::lock_token_owner(&mut tx, &token_hash)
        .await?
        .ok_or_else(link_invalid)?;
    if !queries::take_token(&mut tx, &token_hash, Purpose::Confirm).await? {
        return Err(link_invalid());
    }
    let email = queries::confirm_account(&mut tx, id, &password_hash)
        .await?
        .ok_or_else(link_invalid)?;
    queries::delete_tokens(&mut tx, id).await?;
    let proof = Proof::Password(&password_hash);
    let cookie = session::start(&mut *tx, &state.config, &headers, id, proof)
        .await?
        .ok_or_else(link_invalid)?;
    tx.commit().await?;
    Ok((cookie, Json(Account { id, email })))
}

/// Used, expired and unknown links are refused alike.
pub(super) fn link_invalid() -> ApiError {
    ApiError::new(StatusCode::BAD_REQUEST, "link_invalid")
}

/// Emails a new confirmation link, if the address has an account that waits for one.
#[utoipa::path(
    post,
    path = "/api/v1/auth/resend",
    request_body = EmailAddress,
    responses((status = ACCEPTED), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn resend_confirmation(
    State(state): State<AppState>,
    language: Language,
    Json(body): Json<EmailAddress>,
) -> Result<StatusCode, ApiError> {
    let email = body.normalized()?;
    state.accounts.limits.resend_email(&email)?;

    state.connections.clone().spawn(async move {
        if let Err(error) = send_again(&state, &email, language).await {
            tracing::error!(%error, "a confirmation link could not be sent again");
        }
    });
    Ok(StatusCode::ACCEPTED)
}

async fn send_again(state: &AppState, email: &str, language: Language) -> Result<(), sqlx::Error> {
    if let Some(account) = queries::find_account(&state.db, email).await?
        && !account.confirmed
    {
        send_confirmation(state, account.id, email, language).await?;
    }
    Ok(())
}
