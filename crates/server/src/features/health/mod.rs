//! Probes for Docker and monitoring. They are not part of the API and have no rate limit.

mod queries;

use std::time::Duration;

use axum::{Router, extract::State, http::StatusCode, routing::get};

use crate::{error::ApiError, state::AppState};

const DATABASE_TIMEOUT: Duration = Duration::from_secs(2);

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/healthz", get(alive))
        .route("/readyz", get(ready))
}

async fn alive() -> StatusCode {
    StatusCode::OK
}

async fn ready(State(state): State<AppState>) -> Result<StatusCode, ApiError> {
    let answer = tokio::time::timeout(DATABASE_TIMEOUT, queries::ping(&state.db)).await;
    if matches!(answer, Ok(Ok(()))) {
        return Ok(StatusCode::OK);
    }
    tracing::warn!("the database does not answer");
    Err(ApiError::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "database_unavailable",
    ))
}
