//! The list of sessions, and ending them.

use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use serde::Serialize;
use time::OffsetDateTime;
use utoipa::ToSchema;
use uuid::Uuid;

use super::{
    CurrentUser, queries,
    session::{self, SetCookie},
};
use crate::{
    error::{ApiError, ErrorBody},
    state::AppState,
};

#[derive(Serialize, ToSchema)]
pub struct Session {
    id: Uuid,
    /// What the browser said it is when it logged in.
    user_agent: String,
    #[serde(with = "time::serde::rfc3339")]
    created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    last_used_at: OffsetDateTime,
    /// The session of this request.
    current: bool,
}

/// The sessions of the account, the last used first.
#[utoipa::path(
    get,
    path = "/api/v1/auth/sessions",
    responses((status = OK, body = [Session]), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn list_sessions(
    State(state): State<AppState>,
    user: CurrentUser,
) -> Result<Json<Vec<Session>>, ApiError> {
    let sessions = queries::list_sessions(&state.db, user.id).await?;
    let sessions = sessions
        .into_iter()
        .map(|session| Session {
            current: session.id == user.session_id,
            id: session.id,
            user_agent: session.user_agent,
            created_at: session.created_at,
            last_used_at: session.last_used_at,
        })
        .collect();
    Ok(Json(sessions))
}

/// Ends all sessions of the account but the one of this request.
#[utoipa::path(
    delete,
    path = "/api/v1/auth/sessions",
    responses((status = NO_CONTENT), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn end_other_sessions(
    State(state): State<AppState>,
    user: CurrentUser,
) -> Result<StatusCode, ApiError> {
    let ended = queries::delete_sessions(&state.db, user.id, Some(user.session_id)).await?;
    state.accounts.session_ends.announce(ended);
    Ok(StatusCode::NO_CONTENT)
}

/// Ends one session of the account.
#[utoipa::path(
    delete,
    path = "/api/v1/auth/sessions/{id}",
    params(("id" = Uuid, Path)),
    responses((status = NO_CONTENT), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn end_session(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
) -> Result<(Option<SetCookie>, StatusCode), ApiError> {
    if !queries::delete_session(&state.db, user.id, id).await? {
        return Err(ApiError::from_status(StatusCode::NOT_FOUND));
    }
    state.accounts.session_ends.announce([id]);
    // Ending the own session is a logout.
    let cookie =
        (id == user.session_id).then(|| session::with_cookie(session::clear_cookie(&state.config)));
    Ok((cookie, StatusCode::NO_CONTENT))
}
