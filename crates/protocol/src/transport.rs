//! The websocket as this crate sees it. Server and runner use different websocket libraries.

use std::{pin::Pin, time::Duration};

use bytes::Bytes;
use futures_util::{Sink, SinkExt, Stream};
use tokio::time::timeout;

const CLOSE_LIMIT: Duration = Duration::from_secs(1);

#[derive(Debug)]
pub enum Frame {
    Text(String),
    Binary(Bytes),
    Ping,
    Pong,
    Close(CloseReason),
}

/// Close codes above 4000 are our own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CloseReason {
    pub code: u16,
    pub text: String,
}

impl CloseReason {
    pub const STOPPING: u16 = 1001;
    pub const PROTOCOL_ERROR: u16 = 1002;
    /// Never sent. It stands for a close message without a code.
    pub const NO_CODE: u16 = 1005;
    /// `refused` says why.
    pub const REFUSED: u16 = 1008;
    pub const TOO_LARGE: u16 = 1009;
    /// Another connection of the same runner took over.
    pub const REPLACED: u16 = 4000;
    /// The other side does not read what it is sent.
    pub const TOO_SLOW: u16 = 4001;

    pub fn new(code: u16, text: impl Into<String>) -> Self {
        Self {
            code,
            text: text.into(),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum TransportError {
    #[error("a message is too large")]
    TooLarge,
    /// The peer broke the rules of websockets.
    #[error("not a valid websocket message")]
    Invalid,
    #[error("the network connection is lost")]
    Lost,
}

pub(crate) type FrameSink = Pin<Box<dyn Sink<Frame, Error = TransportError> + Send>>;
pub(crate) type FrameStream = Pin<Box<dyn Stream<Item = Result<Frame, TransportError>> + Send>>;

/// An open websocket. It must refuse messages above `limits::MAX_FRAME_BYTES`.
pub struct Transport {
    pub(crate) sink: FrameSink,
    pub(crate) stream: FrameStream,
}

impl Transport {
    pub fn new(
        sink: impl Sink<Frame, Error = TransportError> + Send + 'static,
        stream: impl Stream<Item = Result<Frame, TransportError>> + Send + 'static,
    ) -> Self {
        Self {
            sink: Box::pin(sink),
            stream: Box::pin(stream),
        }
    }

    /// Says goodbye, if the network still takes it.
    pub async fn close(&mut self, reason: CloseReason) {
        let goodbye = async {
            let _ = self.sink.send(Frame::Close(reason)).await;
            let _ = self.sink.close().await;
        };
        let _ = timeout(CLOSE_LIMIT, goodbye).await;
    }
}
