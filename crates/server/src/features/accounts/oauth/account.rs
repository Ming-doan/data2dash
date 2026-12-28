//! Which account a login at a provider belongs to.
//!
//! The ID of the person at the provider decides, never the address. An address only creates a
//! new account. It never opens one that somebody has logged in to: its owner links the provider
//! while logged in.

use axum::http::{HeaderMap, StatusCode};
use uuid::Uuid;

use super::{Provider, gateway, profile::Profile, queries};
use crate::{
    error::ApiError,
    features::accounts::{
        address, queries as account_queries,
        session::{self, Proof, SetCookie},
        token,
    },
    state::AppState,
};

/// Nobody gets an account, or a login for one, without an address that the provider checked.
fn verified_email(profile: &Profile) -> Result<&str, ApiError> {
    profile
        .verified_email
        .as_deref()
        .ok_or_else(|| ApiError::new(StatusCode::FORBIDDEN, "oauth_email_unverified"))
}

/// Logs in to the account of the provider ID, or registers one.
pub async fn sign_in(
    state: &AppState,
    provider: Provider,
    headers: &HeaderMap,
    profile: Profile,
) -> Result<SetCookie, ApiError> {
    let proof = || Proof::Identity {
        provider: provider.name(),
        subject: &profile.subject,
    };
    let owner = queries::identity_owner(&state.db, provider.name(), &profile.subject).await?;
    if let Some(user_id) = owner {
        return session::start(&state.db, &state.config, headers, user_id, proof())
            .await?
            .ok_or_else(gateway::failed);
    }

    let email = address::normalize(verified_email(&profile)?)
        .ok_or_else(|| ApiError::new(StatusCode::BAD_REQUEST, "invalid_email"))?;
    let mut tx = state.db.begin().await?;
    let account = queries::lock_account_of(&mut tx, &email).await?;
    if account.confirmed {
        return Err(ApiError::new(StatusCode::CONFLICT, "oauth_account_exists"));
    }
    // An account that nobody confirmed holds nothing and lets nobody in, so this is a
    // registration, with the address proven by the provider.
    if !state.config.signup.allows(&email) {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "signup_closed"));
    }
    queries::confirm_without_password(&mut tx, account.id).await?;
    account_queries::delete_tokens(&mut tx, account.id).await?;
    if !queries::add_identity(&mut tx, account.id, provider.name(), &profile.subject).await? {
        return Err(gateway::failed());
    }
    let cookie = session::start(&mut *tx, &state.config, headers, account.id, proof())
        .await?
        .ok_or_else(gateway::failed)?;
    tx.commit().await?;
    Ok(cookie)
}

/// Adds the provider to the account that asked for it, if this browser is still logged in with
/// the same session.
pub async fn link(
    state: &AppState,
    provider: Provider,
    headers: &HeaderMap,
    session_id: Uuid,
    profile: Profile,
) -> Result<(), ApiError> {
    let logged_out = || ApiError::new(StatusCode::UNAUTHORIZED, "not_logged_in");
    let token = session::token_from(headers, &state.config).ok_or_else(logged_out)?;
    let token_hash = token::hash(token);
    let user_id = queries::session_owner(&state.db, session_id, &token_hash)
        .await?
        .ok_or_else(logged_out)?;

    let mut tx = state.db.begin().await?;
    queries::lock_user(&mut tx, user_id).await?;
    // Again under the lock, so that a password change or an unlink that ended the session wins.
    if queries::session_owner(&mut *tx, session_id, &token_hash)
        .await?
        .is_none()
    {
        return Err(logged_out());
    }
    verified_email(&profile)?;
    if !queries::add_identity(&mut tx, user_id, provider.name(), &profile.subject).await? {
        let owner = queries::identity_owner(&mut *tx, provider.name(), &profile.subject).await?;
        match owner {
            Some(owner) if owner == user_id => {}
            Some(_) => return Err(ApiError::new(StatusCode::CONFLICT, "oauth_identity_taken")),
            None => return Err(ApiError::new(StatusCode::CONFLICT, "oauth_provider_linked")),
        }
    }
    tx.commit().await?;
    Ok(())
}
