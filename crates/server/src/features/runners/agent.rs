//! What a runner says about its AI program. The server asks the runner each time and keeps
//! nothing.

use std::time::Duration;

use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use data2dash_protocol::agents::{self, AgentStatus, GetAgentStatus};
use serde::Serialize;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use utoipa::ToSchema;
use uuid::Uuid;

use super::queries;
use crate::{
    error::{ApiError, ErrorBody},
    features::accounts::CurrentUser,
    state::AppState,
};

/// The runner starts its AI program to answer.
const STATUS_LIMIT: Duration = Duration::from_secs(20);
/// A sign-in that ends within this time is worth a warning.
const SOON: time::Duration = time::Duration::days(10);

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AgentState {
    Ready,
    NotSetUp,
    NotInstalled,
    /// Older than the oldest version that the runner supports.
    Outdated,
    NotLoggedIn,
    /// The program is signed in another way than the chosen one.
    OtherLogin,
    NotSupported,
    /// The runner could not check it, or knows a state that this server does not.
    Unknown,
}

#[derive(Serialize, ToSchema)]
pub struct RunnerAgent {
    /// `claude` or `codex`. Empty when nothing is set up.
    agent: String,
    state: AgentState,
    #[schema(required)]
    version: Option<String>,
    #[schema(required)]
    minimum_version: Option<String>,
    /// The name of the sign-in method, such as `claude-plan`.
    #[schema(required)]
    login_method: Option<String>,
    /// The earliest time at which the sign-in can end. Keys have no such time.
    #[serde(with = "time::serde::rfc3339::option")]
    #[schema(required)]
    login_ends_at: Option<OffsetDateTime>,
    /// It ends in 10 days or less, or has ended.
    ends_soon: bool,
}

impl From<agents::AgentState> for AgentState {
    fn from(state: agents::AgentState) -> Self {
        match state {
            agents::AgentState::Ready => Self::Ready,
            agents::AgentState::NotSetUp => Self::NotSetUp,
            agents::AgentState::NotInstalled => Self::NotInstalled,
            agents::AgentState::Outdated => Self::Outdated,
            agents::AgentState::NotLoggedIn => Self::NotLoggedIn,
            agents::AgentState::OtherLogin => Self::OtherLogin,
            agents::AgentState::NotSupported => Self::NotSupported,
            agents::AgentState::Unknown => Self::Unknown,
        }
    }
}

impl From<AgentStatus> for RunnerAgent {
    fn from(status: AgentStatus) -> Self {
        let login_ends_at = status
            .login_ends_at
            .and_then(|time| OffsetDateTime::parse(&time, &Rfc3339).ok());
        let limit = OffsetDateTime::now_utc() + SOON;
        Self {
            agent: status.agent,
            state: status.state.into(),
            version: status.version,
            minimum_version: status.minimum_version,
            login_method: status.login_method,
            login_ends_at,
            ends_soon: login_ends_at.is_some_and(|end| end <= limit),
        }
    }
}

/// The AI program of a runner and its sign-in.
#[utoipa::path(
    get,
    path = "/api/v1/runners/{id}/agent",
    params(("id" = Uuid, Path)),
    responses((status = OK, body = RunnerAgent), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn runner_agent(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
) -> Result<Json<RunnerAgent>, ApiError> {
    if !queries::exists(&state.db, user.id, id).await? {
        return Err(ApiError::from_status(StatusCode::NOT_FOUND));
    }
    let call = state.runners.call(id, GetAgentStatus {}, STATUS_LIMIT);
    let status = call.await?.answer().await?;
    Ok(Json(status.into()))
}
