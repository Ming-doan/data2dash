use axum::http::StatusCode;
use data2dash_protocol::{CallError, Failure};

use crate::error::ApiError;

/// Lets handlers use `?` on requests to a runner. A feature with error codes of its own looks at
/// `CallError::Failed` first.
impl From<CallError> for ApiError {
    fn from(error: CallError) -> Self {
        match &error {
            CallError::Disconnected => offline(),
            CallError::Busy | CallError::TooSlow => busy(),
            CallError::DeadlineExceeded => timeout(),
            CallError::TooLarge => Self::from_status(StatusCode::PAYLOAD_TOO_LARGE),
            CallError::InvalidAnswer => failed(),
            CallError::Failed(failure) => match failure.code.as_str() {
                Failure::DEADLINE_EXCEEDED => timeout(),
                Failure::OVERLOADED => busy(),
                Failure::UNKNOWN_KIND => outdated(),
                _ => {
                    // The text comes from the runner and could hold data, so it is not logged.
                    tracing::warn!(
                        "a runner answered with an error that the feature does not know"
                    );
                    failed()
                }
            },
        }
    }
}

fn offline() -> ApiError {
    ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "runner_offline")
}

fn busy() -> ApiError {
    ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "runner_busy")
}

fn timeout() -> ApiError {
    ApiError::new(StatusCode::GATEWAY_TIMEOUT, "runner_timeout")
}

fn outdated() -> ApiError {
    ApiError::new(StatusCode::BAD_GATEWAY, "runner_outdated")
}

fn failed() -> ApiError {
    ApiError::new(StatusCode::BAD_GATEWAY, "runner_error")
}
