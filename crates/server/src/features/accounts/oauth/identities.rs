//! The login methods of an account: see them, add a provider and remove one.
//!
//! A change needs more than a session cookie. An account with a password gives the password. An
//! account without one has to have logged in within the last minutes.

use std::time::Duration;

use axum::{
    Extension, Json,
    extract::{Path, State},
    http::StatusCode,
};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use utoipa::ToSchema;

use super::{
    Provider,
    flow::{self, Authorize},
    queries,
};
use crate::{
    error::{ApiError, ErrorBody},
    features::accounts::{CurrentUser, password, queries as account_queries, session::SetCookie},
    http::client_ip::ClientIp,
    state::AppState,
};

/// How long after a login an account without a password may change its login methods.
const FRESH: Duration = Duration::from_secs(10 * 60);

#[derive(Serialize, ToSchema)]
pub struct Identity {
    provider: Provider,
    #[serde(with = "time::serde::rfc3339")]
    created_at: OffsetDateTime,
}

#[derive(Serialize, ToSchema)]
pub struct LoginMethods {
    /// Whether the account has a password. One without can get it with `forgot-password`.
    password: bool,
    identities: Vec<Identity>,
}

#[derive(Deserialize, ToSchema)]
pub struct LinkRequest {
    /// Needed when the account has a password.
    password: Option<String>,
    /// The path of the web app to open afterwards, also after a failure. Default `/`.
    next: Option<String>,
}

#[derive(Deserialize, ToSchema)]
pub struct UnlinkRequest {
    /// Needed when the account has a password.
    password: Option<String>,
}

/// The login methods of the account.
#[utoipa::path(
    get,
    path = "/api/v1/auth/identities",
    responses((status = OK, body = LoginMethods), (status = "4XX", body = ErrorBody)),
)]
pub(in crate::features::accounts) async fn list_identities(
    State(state): State<AppState>,
    user: CurrentUser,
) -> Result<Json<LoginMethods>, ApiError> {
    let password = account_queries::password_of(&state.db, user.id).await?;
    let identities = queries::list_identities(&state.db, user.id)
        .await?
        .into_iter()
        .filter_map(|row| {
            let provider = Provider::ALL
                .into_iter()
                .find(|p| p.name() == row.provider)?;
            Some(Identity {
                provider,
                created_at: row.created_at,
            })
        })
        .collect();
    Ok(Json(LoginMethods {
        password: password.is_some(),
        identities,
    }))
}

/// Starts to add a provider. The browser has to open the address of the answer.
#[utoipa::path(
    post,
    path = "/api/v1/auth/identities/{provider}/link",
    params(("provider" = Provider, Path)),
    request_body = LinkRequest,
    responses((status = OK, body = Authorize), (status = "4XX", body = ErrorBody)),
)]
pub(in crate::features::accounts) async fn link_provider(
    State(state): State<AppState>,
    Extension(visitor): Extension<ClientIp>,
    user: CurrentUser,
    Path(provider): Path<Provider>,
    Json(body): Json<LinkRequest>,
) -> Result<(SetCookie, Json<Authorize>), ApiError> {
    confirm_person(&state, &user, visitor, body.password).await?;
    flow::begin(&state, provider, body.next, Some(user.session_id)).await
}

/// Removes a provider, unless it is the last way into the account. Ends all other sessions.
#[utoipa::path(
    post,
    path = "/api/v1/auth/identities/{provider}/unlink",
    params(("provider" = Provider, Path)),
    request_body = UnlinkRequest,
    responses((status = NO_CONTENT), (status = "4XX", body = ErrorBody)),
)]
pub(in crate::features::accounts) async fn unlink_provider(
    State(state): State<AppState>,
    Extension(visitor): Extension<ClientIp>,
    user: CurrentUser,
    Path(provider): Path<Provider>,
    Json(body): Json<UnlinkRequest>,
) -> Result<StatusCode, ApiError> {
    confirm_person(&state, &user, visitor, body.password).await?;
    // A provider that is switched off lets nobody in, so it does not count as a way in.
    let usable: Vec<String> = state
        .config
        .oauth
        .configured()
        .filter(|other| *other != provider)
        .map(|other| other.name().to_owned())
        .collect();

    let mut tx = state.db.begin().await?;
    // Two requests at once take this lock one after the other, so the second one sees what the
    // first one removed.
    let has_password = queries::lock_user(&mut tx, user.id).await?;
    if !queries::delete_identity(&mut tx, user.id, provider.name()).await? {
        return Err(ApiError::from_status(StatusCode::NOT_FOUND));
    }
    if !has_password && !queries::has_identity_among(&mut tx, user.id, &usable).await? {
        return Err(ApiError::new(StatusCode::CONFLICT, "last_login_method"));
    }
    let ended = account_queries::delete_sessions(&mut *tx, user.id, Some(user.session_id)).await?;
    tx.commit().await?;

    state.accounts.session_ends.announce(ended);
    Ok(StatusCode::NO_CONTENT)
}

/// Makes sure that the person at the browser is the owner, not only somebody with the session.
async fn confirm_person(
    state: &AppState,
    user: &CurrentUser,
    visitor: ClientIp,
    given: Option<String>,
) -> Result<(), ApiError> {
    let again = || ApiError::new(StatusCode::FORBIDDEN, "reauthentication_required");
    let Some(hash) = account_queries::password_of(&state.db, user.id).await? else {
        let fresh =
            queries::session_is_younger(&state.db, user.session_id, FRESH.as_secs_f64()).await?;
        return fresh.then_some(()).ok_or_else(again);
    };
    let wrong = || ApiError::new(StatusCode::BAD_REQUEST, "wrong_password");
    let given = password::normalize(&given.ok_or_else(again)?);
    if given.chars().count() > password::MAX_CHARACTERS {
        return Err(wrong());
    }
    state.accounts.limits.login(&user.email, visitor)?;
    let matches = state.accounts.passwords.matches(given, Some(hash)).await?;
    matches.then_some(()).ok_or_else(wrong)
}
