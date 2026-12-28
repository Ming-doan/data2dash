use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::Serialize;
use serde_json::Value;
use utoipa::ToSchema;

/// The one JSON shape of every error answer.
#[derive(Serialize, ToSchema)]
pub struct ErrorBody {
    pub code: &'static str,
    /// Translation key of the message for the user.
    pub message_key: String,
    #[schema(required)]
    pub details: Option<Value>,
}

#[derive(Debug)]
pub struct ApiError {
    status: StatusCode,
    code: &'static str,
    details: Option<Value>,
}

impl ApiError {
    pub const fn new(status: StatusCode, code: &'static str) -> Self {
        Self {
            status,
            code,
            details: None,
        }
    }

    pub fn with_details(mut self, details: Value) -> Self {
        self.details = Some(details);
        self
    }

    /// For answers that carry the error in a way other than the JSON body.
    pub fn code(&self) -> &'static str {
        self.code
    }

    /// For answers that axum or a layer made without a JSON body.
    pub fn from_status(status: StatusCode) -> Self {
        let code = match status {
            StatusCode::NOT_FOUND => "not_found",
            StatusCode::METHOD_NOT_ALLOWED => "method_not_allowed",
            StatusCode::PAYLOAD_TOO_LARGE => "payload_too_large",
            status if status.is_client_error() => "invalid_request",
            _ => "internal_error",
        };
        Self::new(status, code)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let body = ErrorBody {
            code: self.code,
            message_key: format!("errors.{}", self.code),
            details: self.details,
        };
        (self.status, Json(body)).into_response()
    }
}

/// Lets handlers use `?` on queries. The cause goes to the log, never to the client.
impl From<sqlx::Error> for ApiError {
    fn from(error: sqlx::Error) -> Self {
        tracing::error!(%error, "a database query failed");
        Self::from_status(StatusCode::INTERNAL_SERVER_ERROR)
    }
}
