use std::sync::Arc;

use axum::extract::ws::Message;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc};
use tokio_util::sync::CancellationToken;

/// Messages that wait for one browser.
pub const QUEUE_LENGTH: usize = 64;
/// The size of all messages that wait for one browser.
pub const QUEUE_BYTES: usize = 1024 * 1024;

/// The only way to write to a connection. A browser that reads too slowly loses the connection,
/// so memory cannot grow without limit. It then reconnects and loads the current data.
#[derive(Clone)]
pub struct Outbox {
    queue: mpsc::Sender<Queued>,
    room: Arc<Semaphore>,
    overflow: CancellationToken,
}

pub struct Queued {
    pub message: Message,
    /// Given back when the message is written.
    pub _room: OwnedSemaphorePermit,
}

impl Outbox {
    pub fn new() -> (Self, mpsc::Receiver<Queued>) {
        let (queue, queued) = mpsc::channel(QUEUE_LENGTH);
        let outbox = Self {
            queue,
            room: Arc::new(Semaphore::new(QUEUE_BYTES)),
            overflow: CancellationToken::new(),
        };
        (outbox, queued)
    }

    pub fn push(&self, message: Message) {
        if self.queue(message).is_none() {
            self.overflow.cancel();
        }
    }

    fn queue(&self, message: Message) -> Option<()> {
        let bytes = match &message {
            Message::Text(text) => text.len(),
            Message::Binary(data) => data.len(),
            Message::Ping(_) | Message::Pong(_) | Message::Close(_) => 0,
        };
        let room = self.room.clone();
        let _room = room.try_acquire_many_owned(bytes.try_into().ok()?).ok()?;
        self.queue.try_send(Queued { message, _room }).ok()
    }

    /// Returns when a message did not fit.
    pub async fn overflowed(&self) {
        self.overflow.cancelled().await;
    }
}

#[cfg(test)]
mod tests {
    use futures_util::FutureExt;

    use super::*;

    #[test]
    fn one_message_too_many_ends_the_connection() {
        let (outbox, _queued) = Outbox::new();

        for _ in 0..QUEUE_LENGTH {
            outbox.push(Message::text("event"));
        }
        assert!(outbox.overflowed().now_or_never().is_none());

        outbox.push(Message::text("event"));
        assert!(outbox.overflowed().now_or_never().is_some());
    }

    #[test]
    fn a_few_large_messages_end_the_connection_too() {
        let (outbox, mut queued) = Outbox::new();
        let large = || Message::text("x".repeat(QUEUE_BYTES / 2));

        outbox.push(large());
        outbox.push(large());
        drop(queued.try_recv().unwrap());
        outbox.push(large());
        assert!(outbox.overflowed().now_or_never().is_none());

        outbox.push(large());
        assert!(outbox.overflowed().now_or_never().is_some());
    }
}
