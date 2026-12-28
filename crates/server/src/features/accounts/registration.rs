//! Register, confirm the email address, and ask for the link again.

use std::time::Duration;

use axum::{Json, extract::State, http::StatusCode};
use serde::Deserialize;
use utoipa::ToSchema;

use super::{
    address,
    messages::{self, Notice},
    password,
    queries::{self, Purpose},
    token,
};
use crate::{
    error::{ApiError, ErrorBody},
    mail::Language,
    state::AppState,
};

const CONFIRMATION_LIFETIME: Duration = Duration::from_secs(24 * 60 * 60);

#[derive(Deserialize, ToSchema)]
pub struct Registration {
    email: String,
    password: String,
}

#[derive(Deserialize, ToSchema)]
pub struct EmailAddress {
    email: String,
}

impl EmailAddress {
    pub(super) fn normalized(&self) -> Result<String, ApiError> {
        required_address(&self.email)
    }
}

fn required_address(input: &str) -> Result<String, ApiError> {
    address::normalize(input).ok_or_else(|| ApiError::new(StatusCode::BAD_REQUEST, "invalid_email"))
}

/// The token from a link in an email.
#[derive(Deserialize, ToSchema)]
pub struct LinkToken {
    token: String,
}

/// Creates an account and emails a link that confirms the address. The answer is the same when
/// the address has an account or may not register.
#[utoipa::path(
    post,
    path = "/api/v1/auth/register",
    request_body = Registration,
    responses((status = ACCEPTED), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn register(
    State(state): State<AppState>,
    language: Language,
    Json(body): Json<Registration>,
) -> Result<StatusCode, ApiError> {
    let email = required_address(&body.email)?;
    let password = password::accept(&body.password)?;
    state.accounts.limits.confirmation_email(&email)?;
    let password_hash = state.accounts.passwords.hash(password).await?;

    // Everything that depends on the account happens after the answer, so that its time tells
    // nothing. The same is true for the other requests that only take an address.
    state.connections.clone().spawn(async move {
        if let Err(error) = sign_up(&state, &email, &password_hash, language).await {
            tracing::error!(%error, "a registration failed");
        }
    });
    Ok(StatusCode::ACCEPTED)
}

async fn sign_up(
    state: &AppState,
    email: &str,
    password_hash: &str,
    language: Language,
) -> Result<(), sqlx::Error> {
    let account = queries::find_account(&state.db, email).await?;
    if account.is_some_and(|account| account.confirmed) {
        let link = format!("{}/login", state.config.public_origin);
        let letter = messages::letter(language, Notice::AlreadyRegistered(&link));
        state.mailer.send(email, letter).await;
    } else if state.config.signup.allows(email) {
        let user_id = queries::create_account(&state.db, email).await?;
        send_confirmation(state, user_id, email, password_hash, language).await?;
    }
    Ok(())
}

pub(super) async fn send_confirmation(
    state: &AppState,
    user_id: uuid::Uuid,
    email: &str,
    password_hash: &str,
    language: Language,
) -> Result<(), sqlx::Error> {
    let token = token::generate();
    queries::add_token(
        &state.db,
        &token::hash(&token),
        user_id,
        Purpose::Confirm,
        Some(password_hash),
        CONFIRMATION_LIFETIME.as_secs_f64(),
    )
    .await?;
    // After `#`, a browser does not send the token to any server, so it reaches no log.
    let link = format!("{}/verify#token={token}", state.config.public_origin);
    let letter = messages::letter(language, Notice::Confirm(&link));
    state.mailer.send(email, letter).await;
    Ok(())
}

/// Confirms the address of the account that the link was made for.
#[utoipa::path(
    post,
    path = "/api/v1/auth/verify",
    request_body = LinkToken,
    responses((status = NO_CONTENT), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn verify_email(
    State(state): State<AppState>,
    Json(body): Json<LinkToken>,
) -> Result<StatusCode, ApiError> {
    let token_hash = token::hash(&body.token);
    let mut tx = state.db.begin().await?;
    let user_id = queries::lock_token_owner(&mut tx, &token_hash)
        .await?
        .ok_or_else(link_invalid)?;
    let password_hash = queries::take_token(&mut tx, &token_hash, Purpose::Confirm)
        .await?
        .and_then(|used| used.password_hash)
        .ok_or_else(link_invalid)?;
    if !queries::confirm_account(&mut tx, user_id, &password_hash).await? {
        return Err(link_invalid());
    }
    queries::delete_tokens(&mut tx, user_id).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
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
    state.accounts.limits.confirmation_email(&email)?;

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
        && let Some(password_hash) = queries::latest_registration(&state.db, account.id).await?
    {
        send_confirmation(state, account.id, email, &password_hash, language).await?;
    }
    Ok(())
}
