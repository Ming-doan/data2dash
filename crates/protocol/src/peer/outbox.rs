use std::sync::Arc;

use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc};
use tokio_util::sync::CancellationToken;

use crate::{
    limits::{MAX_FRAME_BYTES, MAX_OPEN_REQUESTS},
    request::SendError,
    transport::Frame,
};

/// Bytes that wait for the network in one connection.
const ROOM: usize = 2 * MAX_FRAME_BYTES;
/// Added to the size of each frame, so that `ROOM` also limits their number.
const FRAME_COST: usize = 4096;
/// Each open request has at most one cancel message and a few credit messages waiting.
const CONTROL_FRAMES: usize = 2 * MAX_OPEN_REQUESTS * 8;

/// The only way to write to a connection. One queue keeps the order of all messages.
pub struct Outbox {
    queue: mpsc::Sender<Queued>,
    room: Arc<Semaphore>,
    overflow: CancellationToken,
}

pub struct Queued {
    pub frame: Frame,
    /// Given back when the frame is written.
    pub room: Option<OwnedSemaphorePermit>,
}

impl Outbox {
    pub fn new() -> (Self, mpsc::Receiver<Queued>) {
        let (queue, queued) = mpsc::channel(ROOM / FRAME_COST + CONTROL_FRAMES);
        let outbox = Self {
            queue,
            room: Arc::new(Semaphore::new(ROOM)),
            overflow: CancellationToken::new(),
        };
        (outbox, queued)
    }

    /// Waits for room. The frame is queued exactly when this returns `Ok`.
    pub async fn send(&self, frame: Frame) -> Result<(), SendError> {
        let bytes = match &frame {
            Frame::Text(text) => text.len(),
            Frame::Binary(data) => data.len(),
            Frame::Ping | Frame::Pong | Frame::Close(_) => 0,
        };
        let room = self.room.clone();
        let room = room
            .acquire_many_owned((bytes + FRAME_COST) as u32)
            .await
            .map_err(|_| SendError::Ended)?;
        self.queue(frame, Some(room));
        Ok(())
    }

    /// For short messages from code that cannot wait. When even these find no place, the other
    /// side does not read, and the connection ends.
    pub fn push(&self, frame: Frame) {
        self.queue(frame, None);
    }

    fn queue(&self, frame: Frame, room: Option<OwnedSemaphorePermit>) {
        if self.queue.try_send(Queued { frame, room }).is_err() {
            self.overflow.cancel();
        }
    }

    /// Returns when a message did not fit.
    pub async fn overflowed(&self) {
        self.overflow.cancelled().await;
    }

    /// Nothing is written any more. Wakes everyone who waits for room.
    pub fn close(&self) {
        self.room.close();
    }
}
