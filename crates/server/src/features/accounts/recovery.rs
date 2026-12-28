//! Forgot, reset and change the password.

use std::time::Duration;

use axum::{Extension, Json, extract::State, http::StatusCode};
use serde::Deserialize;
use utoipa::ToSchema;

use super::{
    CurrentUser,
    messages::{self, Notice},
    password,
    queries::{self, Purpose},
    registration::{self, EmailAddress},
    token,
};
use crate::{
    error::{ApiError, ErrorBody},
    http::client_ip::ClientIp,
    mail::Language,
    state::AppState,
};

const RESET_LIFETIME: Duration = Duration::from_secs(30 * 60);

#[derive(Deserialize, ToSchema)]
pub struct PasswordReset {
    token: String,
    password: String,
}

#[derive(Deserialize, ToSchema)]
pub struct PasswordChange {
    current_password: String,
    new_password: String,
}

/// Emails a link that sets a new password. The answer is the same without an account.
#[utoipa::path(
    post,
    path = "/api/v1/auth/forgot-password",
    request_body = EmailAddress,
    responses((status = ACCEPTED), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn forgot_password(
    State(state): State<AppState>,
    language: Language,
    Json(body): Json<EmailAddress>,
) -> Result<StatusCode, ApiError> {
    let email = body.normalized()?;
    state.accounts.limits.reset_email(&email)?;

    state.connections.clone().spawn(async move {
        if let Err(error) = send_link(&state, &email, language).await {
            tracing::error!(%error, "a password link could not be sent");
        }
    });
    Ok(StatusCode::ACCEPTED)
}

async fn send_link(state: &AppState, email: &str, language: Language) -> Result<(), sqlx::Error> {
    let Some(account) = queries::find_account(&state.db, email).await? else {
        return Ok(());
    };
    // An unconfirmed account can only confirm its address.
    if !account.confirmed {
        if let Some(password_hash) = queries::latest_registration(&state.db, account.id).await? {
            registration::send_confirmation(state, account.id, email, &password_hash, language)
                .await?;
        }
        return Ok(());
    }
    let token = token::generate();
    queries::add_token(
        &state.db,
        &token::hash(&token),
        account.id,
        Purpose::Reset,
        None,
        RESET_LIFETIME.as_secs_f64(),
    )
    .await?;
    let link = format!(
        "{}/reset-password#token={token}",
        state.config.public_origin
    );
    let letter = messages::letter(language, Notice::ResetPassword(&link));
    state.mailer.send(email, letter).await;
    Ok(())
}

/// Sets a new password with the link from the email, and ends all sessions of the account.
#[utoipa::path(
    post,
    path = "/api/v1/auth/reset-password",
    request_body = PasswordReset,
    responses((status = NO_CONTENT), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn reset_password(
    State(state): State<AppState>,
    Json(body): Json<PasswordReset>,
) -> Result<StatusCode, ApiError> {
    // Before the link is used, so that a refused password does not cost it.
    let password = password::accept(&body.password)?;
    let password_hash = state.accounts.passwords.hash(password).await?;
    let token_hash = token::hash(&body.token);

    let mut tx = state.db.begin().await?;
    let user_id = queries::lock_token_owner(&mut tx, &token_hash)
        .await?
        .ok_or_else(registration::link_invalid)?;
    queries::take_token(&mut tx, &token_hash, Purpose::Reset)
        .await?
        .ok_or_else(registration::link_invalid)?;
    queries::set_password(&mut tx, user_id, &password_hash).await?;
    queries::delete_tokens(&mut tx, user_id).await?;
    let ended = queries::delete_sessions(&mut *tx, user_id, None).await?;
    tx.commit().await?;

    state.accounts.session_ends.announce(ended);
    Ok(StatusCode::NO_CONTENT)
}

/// Changes the password and ends all other sessions of the account.
#[utoipa::path(
    post,
    path = "/api/v1/auth/password",
    request_body = PasswordChange,
    responses((status = NO_CONTENT), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn change_password(
    State(state): State<AppState>,
    Extension(visitor): Extension<ClientIp>,
    user: CurrentUser,
    Json(body): Json<PasswordChange>,
) -> Result<StatusCode, ApiError> {
    let wrong = || ApiError::new(StatusCode::BAD_REQUEST, "wrong_password");
    let new = password::accept(&body.new_password)?;
    let current = password::normalize(&body.current_password);
    if current.chars().count() > password::MAX_CHARACTERS {
        return Err(wrong());
    }
    // A stolen session must not make guessing the password free.
    state.accounts.limits.login(&user.email, visitor)?;

    let old_hash = queries::password_of(&state.db, user.id).await?;
    let passwords = &state.accounts.passwords;
    if !passwords.matches(current, old_hash.clone()).await? {
        return Err(wrong());
    }
    let old_hash = old_hash.ok_or_else(wrong)?;
    let new_hash = passwords.hash(new).await?;

    let mut tx = state.db.begin().await?;
    if !queries::replace_password(&mut tx, user.id, &old_hash, &new_hash).await? {
        return Err(wrong());
    }
    queries::delete_tokens(&mut tx, user.id).await?;
    let ended = queries::delete_sessions(&mut *tx, user.id, Some(user.session_id)).await?;
    tx.commit().await?;

    state.accounts.session_ends.announce(ended);
    Ok(StatusCode::NO_CONTENT)
}
