use axum::http::StatusCode;
use data2dash_protocol::{CallError, Failure};

use crate::error::ApiError;

/// Lets handlers use `?` on requests to a runner. A feature with error codes of its own looks at
/// `CallError::Failed` first.
impl From<CallError> for ApiError {
    fn from(error: CallError) -> Self {
        let (status, code) = match &error {
            CallError::Disconnected => (StatusCode::SERVICE_UNAVAILABLE, "runner_offline"),
            CallError::Busy | CallError::TooSlow => {
                (StatusCode::SERVICE_UNAVAILABLE, "runner_busy")
            }
            CallError::DeadlineExceeded => (StatusCode::GATEWAY_TIMEOUT, "runner_timeout"),
            CallError::TooLarge => (StatusCode::PAYLOAD_TOO_LARGE, "payload_too_large"),
            CallError::InvalidAnswer => (StatusCode::BAD_GATEWAY, "runner_error"),
            CallError::Failed(failure) => match failure.code.as_str() {
                Failure::DEADLINE_EXCEEDED => (StatusCode::GATEWAY_TIMEOUT, "runner_timeout"),
                Failure::OVERLOADED => (StatusCode::SERVICE_UNAVAILABLE, "runner_busy"),
                Failure::UNKNOWN_KIND => (StatusCode::BAD_GATEWAY, "runner_outdated"),
                _ => {
                    // The text comes from the runner and could hold data, so it is not logged.
                    tracing::warn!(
                        "a runner answered with an error that the feature does not know"
                    );
                    (StatusCode::BAD_GATEWAY, "runner_error")
                }
            },
        };
        Self::new(status, code)
    }
}
