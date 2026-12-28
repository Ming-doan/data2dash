//! From the open websocket to `welcome`. Callers limit the time with `limits::HANDSHAKE_LIMIT`.

use futures_util::{SinkExt, StreamExt};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::value::to_raw_value;

use crate::{
    limits::MAX_AUTH_MESSAGES,
    message::{Auth, Hello, Message, Refused, Violation, Welcome, encode},
    transport::{Frame, Transport, TransportError},
};

#[derive(Debug, thiserror::Error)]
pub enum HandshakeError {
    #[error("the server refused: {}", .0.code)]
    Refused(Refused),
    #[error(transparent)]
    Violation(#[from] Violation),
    #[error(transparent)]
    Transport(#[from] TransportError),
}

/// The exchange that proves who the runner is. The protocol does not look into the data.
pub struct AuthChannel<'a> {
    transport: &'a mut Transport,
    received: usize,
}

impl<'a> AuthChannel<'a> {
    pub fn new(transport: &'a mut Transport) -> Self {
        Self {
            transport,
            received: 0,
        }
    }

    pub async fn send(&mut self, data: &impl Serialize) -> Result<(), HandshakeError> {
        let data = to_raw_value(data).map_err(|_| Violation::WrongForm("auth"))?;
        send(self.transport, &Auth { data }).await
    }

    pub async fn receive<T: DeserializeOwned>(&mut self) -> Result<T, HandshakeError> {
        self.received += 1;
        if self.received > MAX_AUTH_MESSAGES {
            return Err(Violation::WrongPlace("auth").into());
        }
        match receive(self.transport).await? {
            Message::Auth(auth) => serde_json::from_str(auth.data.get())
                .map_err(|_| Violation::WrongForm("auth").into()),
            Message::Refused(refused) => Err(HandshakeError::Refused(refused)),
            other => Err(Violation::WrongPlace(other.type_name()).into()),
        }
    }
}

/// The server waits for the first message.
pub async fn receive_hello(transport: &mut Transport) -> Result<Hello, HandshakeError> {
    match receive(transport).await? {
        Message::Hello(hello) => Ok(hello),
        other => Err(Violation::WrongPlace(other.type_name()).into()),
    }
}

/// The runner waits for the decision of the server.
pub async fn receive_welcome(transport: &mut Transport) -> Result<Welcome, HandshakeError> {
    match receive(transport).await? {
        Message::Welcome(welcome) => Ok(welcome),
        Message::Refused(refused) => Err(HandshakeError::Refused(refused)),
        other => Err(Violation::WrongPlace(other.type_name()).into()),
    }
}

/// Sends `Hello`, `Welcome` or `Refused`.
pub async fn send(
    transport: &mut Transport,
    message: &impl Serialize,
) -> Result<(), HandshakeError> {
    Ok(transport.sink.send(Frame::Text(encode(message))).await?)
}

async fn receive(transport: &mut Transport) -> Result<Message, HandshakeError> {
    loop {
        match transport.stream.next().await {
            Some(Ok(Frame::Text(text))) => {
                if let Some(message) = Message::decode(&text)? {
                    return Ok(message);
                }
            }
            Some(Ok(Frame::Ping | Frame::Pong)) => {}
            Some(Ok(Frame::Binary(_))) => return Err(Violation::NotAMessage.into()),
            Some(Err(error)) => return Err(error.into()),
            Some(Ok(Frame::Close(_))) | None => return Err(TransportError::Lost.into()),
        }
    }
}
