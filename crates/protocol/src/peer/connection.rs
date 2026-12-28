use std::{sync::Arc, time::Duration};

use futures_util::{SinkExt, StreamExt};
use tokio::{
    sync::mpsc,
    time::{Instant, interval_at, timeout},
};

use super::{
    Shared,
    outbox::{Outbox, Queued},
};
use crate::{
    limits::Timing,
    message::Violation,
    transport::{CloseReason, Frame, FrameSink, FrameStream, Transport, TransportError},
};

/// Moves the messages of one connection. The connection lives as long as `run` runs.
pub struct Connection {
    requests: OpenRequests,
    transport: Transport,
    queued: mpsc::Receiver<Queued>,
    timing: Timing,
}

/// Ends all requests, also when `Connection` is dropped.
struct OpenRequests(Arc<Shared>);

impl Drop for OpenRequests {
    fn drop(&mut self) {
        self.0.end();
    }
}

/// Why a connection ended.
#[derive(Debug, thiserror::Error)]
pub enum Ended {
    #[error("we closed the connection with the code {}", .0.code)]
    ByUs(CloseReason),
    #[error("the other side closed the connection with the code {}", .0.code)]
    ByPeer(CloseReason),
    #[error("the other side is silent")]
    Silent,
    #[error("the other side does not read")]
    NotReading,
    #[error(transparent)]
    Violation(#[from] Violation),
    #[error(transparent)]
    Transport(#[from] TransportError),
}

impl Ended {
    /// What the other side is told, if it can still be told.
    fn goodbye(&self) -> Option<CloseReason> {
        let reason = |code| CloseReason::new(code, self.to_string());
        match self {
            Self::ByUs(reason) => Some(reason.clone()),
            Self::Violation(Violation::TooLarge) | Self::Transport(TransportError::TooLarge) => {
                Some(reason(CloseReason::TOO_LARGE))
            }
            Self::Violation(_) | Self::Transport(TransportError::Invalid) => {
                Some(reason(CloseReason::PROTOCOL_ERROR))
            }
            Self::NotReading => Some(reason(CloseReason::TOO_SLOW)),
            Self::ByPeer(_) | Self::Silent | Self::Transport(TransportError::Lost) => None,
        }
    }
}

impl Connection {
    pub(super) fn new(
        shared: Arc<Shared>,
        transport: Transport,
        queued: mpsc::Receiver<Queued>,
        timing: Timing,
    ) -> Self {
        Self {
            requests: OpenRequests(shared),
            transport,
            queued,
            timing,
        }
    }

    /// Runs until the connection ends. When it returns, open requests have failed and handlers
    /// were told to stop.
    pub async fn run(self) -> Ended {
        let Self {
            requests,
            mut transport,
            mut queued,
            timing,
        } = self;
        let shared = &requests.0;
        let ended = tokio::select! {
            ended = write(&mut transport.sink, &mut queued, timing.silence) => ended,
            ended = read(&mut transport.stream, shared, timing.silence) => ended,
            ended = beat(&shared.outbox, timing.heartbeat) => ended,
            () = shared.outbox.overflowed() => Ended::NotReading,
            reason = shared.closed() => Ended::ByUs(reason),
        };
        drop(requests);
        if let Some(reason) = ended.goodbye() {
            transport.close(reason).await;
        }
        ended
    }
}

async fn write(
    sink: &mut FrameSink,
    queued: &mut mpsc::Receiver<Queued>,
    limit: Duration,
) -> Ended {
    loop {
        let Some(Queued { frame, room }) = queued.recv().await else {
            return Ended::Transport(TransportError::Lost);
        };
        match timeout(limit, sink.send(frame)).await {
            Ok(Ok(())) => drop(room),
            Ok(Err(error)) => return error.into(),
            Err(_) => return Ended::NotReading,
        }
    }
}

async fn read(stream: &mut FrameStream, shared: &Arc<Shared>, silence: Duration) -> Ended {
    loop {
        let result = match timeout(silence, stream.next()).await {
            Err(_) => return Ended::Silent,
            Ok(None) => return Ended::Transport(TransportError::Lost),
            Ok(Some(Err(error))) => return error.into(),
            Ok(Some(Ok(Frame::Close(reason)))) => return Ended::ByPeer(reason),
            Ok(Some(Ok(Frame::Ping | Frame::Pong))) => Ok(()),
            Ok(Some(Ok(Frame::Text(text)))) => shared.receive_text(&text),
            Ok(Some(Ok(Frame::Binary(data)))) => shared.receive_binary(&data),
        };
        if let Err(violation) = result {
            return violation.into();
        }
    }
}

/// The websocket library of the other side answers each ping, so both sides hear something at
/// least this often.
async fn beat(outbox: &Outbox, heartbeat: Duration) -> Ended {
    let mut ticks = interval_at(Instant::now() + heartbeat, heartbeat);
    loop {
        ticks.tick().await;
        outbox.push(Frame::Ping);
    }
}
