//! The JSON messages. Unknown message types and unknown fields come from a newer version and are
//! ignored.

use std::borrow::Cow;

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::value::RawValue;
use uuid::Uuid;

use crate::{limits::MAX_TEXT_BYTES, request::Failure, version::Versions};

/// The first message of a runner. This message, `auth`, `welcome` and `refused` keep their form in
/// every version.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename = "hello")]
pub struct Hello {
    pub versions: Versions,
    /// The version of the runner program, for people to read.
    pub software: String,
}

/// One step of the proof of identity, in either direction.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename = "auth")]
pub struct Auth {
    pub data: Box<RawValue>,
}

/// The server accepts the runner. Requests may follow.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename = "welcome")]
pub struct Welcome {
    pub version: u32,
}

/// The server does not accept the runner and closes the connection.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename = "refused")]
pub struct Refused {
    pub code: String,
    /// The versions that the server speaks.
    pub versions: Versions,
}

/// Codes of `Refused`.
pub mod refusal {
    pub const UNAUTHORIZED: &str = "unauthorized";
    /// The owner removed the runner from the account. It cannot come back.
    pub const REVOKED: &str = "revoked";
    /// Wrong, used or too old. The server does not say which.
    pub const PAIRING_CODE_INVALID: &str = "pairing_code_invalid";
    pub const TOO_MANY_ATTEMPTS: &str = "too_many_attempts";
    /// These keys were paired before, with another code.
    pub const IDENTITY_IN_USE: &str = "identity_in_use";
    /// The server cannot check the runner now.
    pub const UNAVAILABLE: &str = "unavailable";
    pub const UPDATE_RUNNER: &str = "update_runner";
    pub const UPDATE_SERVER: &str = "update_server";
}

/// Asks the other side for something. The ID also names the data streams of the request.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename = "request")]
pub struct Open {
    pub id: Uuid,
    pub kind: String,
    pub params: Box<RawValue>,
    pub timeout_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idempotency_key: Option<Uuid>,
}

/// News about a running request, before its answer.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename = "event")]
pub struct Event {
    pub id: Uuid,
    pub data: Box<RawValue>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename = "done")]
pub struct Done {
    pub id: Uuid,
    pub answer: Box<RawValue>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename = "failed")]
pub struct Failed {
    pub id: Uuid,
    pub error: Failure,
}

/// The asking side needs no answer any more. `Done` or `Failed` still follows.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename = "cancel")]
pub struct Cancel {
    pub id: Uuid,
}

/// The receiver of a stream has read this much and allows as much again.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename = "credit")]
pub struct Credit {
    pub id: Uuid,
    pub bytes: u64,
}

#[derive(Debug)]
pub enum Message {
    Hello(Hello),
    Auth(Auth),
    Welcome(Welcome),
    Refused(Refused),
    Open(Open),
    Event(Event),
    Done(Done),
    Failed(Failed),
    Cancel(Cancel),
    Credit(Credit),
}

/// The other side broke the contract. The connection ends. The texts hold nothing that was
/// received, because it could be secret.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Violation {
    #[error("a message is not JSON with a type")]
    NotAMessage,
    #[error("a message of the type {0} has a wrong form")]
    WrongForm(&'static str),
    #[error("a message of the type {0} has no place here")]
    WrongPlace(&'static str),
    #[error("a binary frame has no complete header")]
    ShortFrame,
    #[error("a message is too large")]
    TooLarge,
    #[error("more data was sent than the window allows")]
    WindowExceeded,
    #[error("more credit was given than was used")]
    TooMuchCredit,
    #[error("too many requests are open")]
    TooManyRequests,
    #[error("the ID of an open request was used again")]
    RepeatedId,
}

#[derive(Deserialize)]
struct Tag<'a> {
    #[serde(borrow, rename = "type")]
    name: Cow<'a, str>,
}

impl Message {
    /// `None` is a type that this version does not know.
    pub fn decode(text: &str) -> Result<Option<Self>, Violation> {
        if text.len() > MAX_TEXT_BYTES {
            return Err(Violation::TooLarge);
        }
        let tag: Tag = serde_json::from_str(text).map_err(|_| Violation::NotAMessage)?;
        Ok(Some(match &*tag.name {
            "hello" => Self::Hello(parse(text, "hello")?),
            "auth" => Self::Auth(parse(text, "auth")?),
            "welcome" => Self::Welcome(parse(text, "welcome")?),
            "refused" => Self::Refused(parse(text, "refused")?),
            "request" => Self::Open(parse(text, "request")?),
            "event" => Self::Event(parse(text, "event")?),
            "done" => Self::Done(parse(text, "done")?),
            "failed" => Self::Failed(parse(text, "failed")?),
            "cancel" => Self::Cancel(parse(text, "cancel")?),
            "credit" => Self::Credit(parse(text, "credit")?),
            _ => return Ok(None),
        }))
    }

    pub fn type_name(&self) -> &'static str {
        match self {
            Self::Hello(_) => "hello",
            Self::Auth(_) => "auth",
            Self::Welcome(_) => "welcome",
            Self::Refused(_) => "refused",
            Self::Open(_) => "request",
            Self::Event(_) => "event",
            Self::Done(_) => "done",
            Self::Failed(_) => "failed",
            Self::Cancel(_) => "cancel",
            Self::Credit(_) => "credit",
        }
    }
}

fn parse<T: DeserializeOwned>(text: &str, name: &'static str) -> Result<T, Violation> {
    serde_json::from_str(text).map_err(|_| Violation::WrongForm(name))
}

/// Writes one of the messages above.
pub fn encode(message: &impl Serialize) -> String {
    serde_json::to_string(message).expect("messages hold only values that JSON can express")
}
