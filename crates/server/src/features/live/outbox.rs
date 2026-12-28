use axum::extract::ws::Message;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// Messages that wait for one browser.
pub const QUEUE_LENGTH: usize = 64;

/// The only way to write to a connection. A browser that reads too slowly loses the connection,
/// so memory cannot grow without limit. It then reconnects and loads the current data.
#[derive(Clone)]
pub struct Outbox {
    queue: mpsc::Sender<Message>,
    overflow: CancellationToken,
}

impl Outbox {
    pub fn new() -> (Self, mpsc::Receiver<Message>) {
        let (queue, queued) = mpsc::channel(QUEUE_LENGTH);
        let outbox = Self {
            queue,
            overflow: CancellationToken::new(),
        };
        (outbox, queued)
    }

    pub fn push(&self, message: Message) {
        if self.queue.try_send(message).is_err() {
            self.overflow.cancel();
        }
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
}
