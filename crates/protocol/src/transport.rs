//! The websocket as this crate sees it. Server and runner use different websocket libraries.

use std::{
    pin::Pin,
    task::{Context, Poll, ready},
    time::Duration,
};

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
    /// The server cannot go on, for example because its database is down.
    pub const FAILED: u16 = 1011;
    /// Another connection of the same runner took over.
    pub const REPLACED: u16 = 4000;
    /// The other side does not read what it is sent.
    pub const TOO_SLOW: u16 = 4001;
    /// The owner removed the runner.
    pub const REVOKED: u16 = 4002;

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

/// A sink that is left alone after its first error. Some, such as `sink_map_err`, panic when they
/// are used again, and saying goodbye uses it again.
pub(crate) struct FrameSink {
    sink: Pin<Box<dyn Sink<Frame, Error = TransportError> + Send>>,
    has_failed: bool,
}

impl FrameSink {
    fn poll(
        &mut self,
        work: impl FnOnce(
            Pin<&mut (dyn Sink<Frame, Error = TransportError> + Send)>,
        ) -> Poll<Result<(), TransportError>>,
    ) -> Poll<Result<(), TransportError>> {
        if self.has_failed {
            return Poll::Ready(Err(TransportError::Lost));
        }
        let result = ready!(work(self.sink.as_mut()));
        self.has_failed = result.is_err();
        Poll::Ready(result)
    }
}

impl Sink<Frame> for FrameSink {
    type Error = TransportError;

    fn poll_ready(
        mut self: Pin<&mut Self>,
        context: &mut Context,
    ) -> Poll<Result<(), Self::Error>> {
        self.poll(|sink| sink.poll_ready(context))
    }

    fn start_send(mut self: Pin<&mut Self>, frame: Frame) -> Result<(), Self::Error> {
        match self.poll(|sink| Poll::Ready(sink.start_send(frame))) {
            Poll::Ready(result) => result,
            Poll::Pending => unreachable!("starting never waits"),
        }
    }

    fn poll_flush(
        mut self: Pin<&mut Self>,
        context: &mut Context,
    ) -> Poll<Result<(), Self::Error>> {
        self.poll(|sink| sink.poll_flush(context))
    }

    fn poll_close(
        mut self: Pin<&mut Self>,
        context: &mut Context,
    ) -> Poll<Result<(), Self::Error>> {
        self.poll(|sink| sink.poll_close(context))
    }
}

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
            sink: FrameSink {
                sink: Box::pin(sink),
                has_failed: false,
            },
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

#[cfg(test)]
mod tests {
    use futures_util::{sink::unfold, stream};

    use super::*;

    #[tokio::test]
    async fn saying_goodbye_after_an_error_does_not_panic() {
        let broken = unfold((), async |(), _: Frame| Err::<(), _>(()));
        let sink = broken.sink_map_err(|()| TransportError::Invalid);
        let mut transport = Transport::new(sink, stream::empty());

        let first = transport.sink.send(Frame::Ping).await;
        assert!(matches!(first, Err(TransportError::Invalid)));

        transport
            .close(CloseReason::new(CloseReason::REFUSED, ""))
            .await;
    }
}
