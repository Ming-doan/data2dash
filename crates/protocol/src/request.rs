use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use uuid::Uuid;

/// One kind of request. Each feature defines its own next to its other types; there is no list of
/// all kinds. Add fields only as optional ones, so that older programs still understand them.
pub trait Request: Serialize + DeserializeOwned + Send + 'static {
    /// `<feature>.<action>`, for example `queries.run`.
    const KIND: &'static str;
    /// Sent while the request runs. `Never` when there is nothing to tell.
    type Event: Serialize + DeserializeOwned + Send + 'static;
    type Answer: Serialize + DeserializeOwned + Send + 'static;

    /// Must be `Some` for a request that changes something, and the same when it is tried again.
    /// The other side then gives the first answer again instead of doing the work twice.
    fn idempotency_key(&self) -> Option<Uuid>;
}

/// The event type of requests without events.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub enum Never {}

/// The error of a request, as it is sent. `message` is for logs and must hold no secrets. The user
/// sees a translated text for `code`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, thiserror::Error)]
#[error("{code}: {message}")]
pub struct Failure {
    pub code: String,
    #[serde(default)]
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<Value>,
}

impl Failure {
    pub const CANCELLED: &str = "cancelled";
    pub const DEADLINE_EXCEEDED: &str = "deadline_exceeded";
    pub const INTERNAL: &str = "internal_error";
    pub const INVALID_REQUEST: &str = "invalid_request";
    pub const OVERLOADED: &str = "overloaded";
    pub const UNKNOWN_KIND: &str = "unknown_kind";

    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            details: None,
        }
    }

    pub fn with_details(mut self, details: Value) -> Self {
        self.details = Some(details);
        self
    }
}

/// Why a request has no answer.
#[derive(Clone, Debug, PartialEq, thiserror::Error)]
pub enum CallError {
    /// It is not known whether the request had an effect.
    #[error("the connection ended")]
    Disconnected,
    #[error("too many requests are open")]
    Busy,
    #[error("the request took too long")]
    DeadlineExceeded,
    /// Our side did not read what arrived, while the connection had no room left.
    #[error("the answer was read too slowly")]
    TooSlow,
    #[error("the request is too large")]
    TooLarge,
    #[error("the answer has an unknown form")]
    InvalidAnswer,
    #[error(transparent)]
    Failed(Failure),
}

/// Why an event or data was not sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SendError {
    /// The request is over. Nobody reads what follows.
    #[error("the request has ended")]
    Ended,
    #[error("the event is too large")]
    TooLarge,
}
