use std::{marker::PhantomData, sync::Arc};

use bytes::Bytes;
use tokio::{
    sync::{Mutex, Semaphore},
    time::{Instant, timeout_at},
};
use uuid::Uuid;

use super::{
    Shared,
    inbox::Received,
    table::{Next, Outcome},
};
use crate::{
    chunk::Chunk,
    request::{CallError, Request, SendError},
    transport::Frame,
};

/// A running request at the other side. Dropping it cancels the request.
///
/// Read it quickly or not at all: unread events and data hold up the other side, and when the
/// connection has too much unread data, the slowest request ends with `CallError::TooSlow`.
pub struct Call<R: Request> {
    shared: Arc<Shared>,
    id: Uuid,
    credit: Arc<Semaphore>,
    deadline: Instant,
    /// Held while input is sent, so that nothing can follow the end of the input. That would end
    /// the whole connection.
    input_ended: Mutex<bool>,
    kind: PhantomData<fn() -> R>,
}

/// What comes before the answer, in the order in which it was sent.
#[derive(Debug, PartialEq, Eq)]
pub enum Item<E> {
    Event(E),
    Data(Bytes),
}

impl<R: Request> Call<R> {
    pub(super) fn new(
        shared: Arc<Shared>,
        id: Uuid,
        credit: Arc<Semaphore>,
        deadline: Instant,
    ) -> Self {
        Self {
            shared,
            id,
            credit,
            deadline,
            input_ended: Mutex::new(false),
            kind: PhantomData,
        }
    }

    pub(super) async fn open(&self, text: String) -> Result<(), CallError> {
        let mark_sent = || self.shared.table().mark_sent(self.id);
        let sending = self.shared.outbox.send_after(Frame::Text(text), mark_sent);
        match timeout_at(self.deadline, sending).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(_)) => Err(CallError::Disconnected),
            Err(_) => Err(CallError::DeadlineExceeded),
        }
    }

    /// The ID of the request, the same in the logs of both sides.
    pub fn id(&self) -> Uuid {
        self.id
    }

    /// The next event or piece of data. After `None`, only the answer is left.
    pub async fn next(&self) -> Result<Option<Item<R::Event>>, CallError> {
        loop {
            match self.receive().await {
                Ok(Received::Data(data)) => return Ok(Some(Item::Data(data))),
                Ok(Received::Event(data)) => match serde_json::from_str(data.get()) {
                    Ok(event) => return Ok(Some(Item::Event(event))),
                    Err(_) => tracing::debug!(id = %self.id, kind = R::KIND, "unknown event"),
                },
                Err(outcome) => return outcome.map(|_| None),
            }
        }
    }

    /// Waits for the answer and drops the events and data before it.
    pub async fn answer(self) -> Result<R::Answer, CallError> {
        loop {
            if let Err(outcome) = self.receive().await {
                let answer = outcome?;
                return serde_json::from_str(answer.get()).map_err(|_| CallError::InvalidAnswer);
            }
        }
    }

    /// Sends input. `Ended` means that the other side needs no more, and `answer` says why, or
    /// that `end_input` was called before.
    pub async fn send(&self, data: Bytes) -> Result<(), SendError> {
        self.before_deadline(async {
            let input_ended = self.input_ended.lock().await;
            if *input_ended {
                return Err(SendError::Ended);
            }
            self.shared.send_data(&self.credit, self.id, data).await
        })
        .await
    }

    /// Tells the other side that the input is complete.
    pub async fn end_input(&self) -> Result<(), SendError> {
        let end = Chunk {
            id: self.id,
            last: true,
            data: Bytes::new(),
        };
        let frame = Frame::Binary(end.encode());
        self.before_deadline(async {
            let mut input_ended = self.input_ended.lock().await;
            if *input_ended {
                return Err(SendError::Ended);
            }
            self.shared.send_item(&self.credit, 0, frame).await?;
            *input_ended = true;
            Ok(())
        })
        .await
    }

    async fn receive(&self) -> Result<Received, Outcome> {
        loop {
            // Also for a request that never stops to send. It changes nothing after the answer.
            if Instant::now() >= self.deadline {
                self.give_up();
            }
            // The lock is released before anything waits.
            let next = self.shared.table().next_of_asked(self.id);
            match next {
                Next::Item(item, credit) => {
                    self.shared.report(self.id, credit);
                    return Ok(item);
                }
                Next::End(outcome) => return Err(outcome),
                Next::Wait(wake) => {
                    if timeout_at(self.deadline, wake.notified()).await.is_err() {
                        self.give_up();
                    }
                }
            }
        }
    }

    async fn before_deadline(
        &self,
        sending: impl Future<Output = Result<(), SendError>>,
    ) -> Result<(), SendError> {
        match timeout_at(self.deadline, sending).await {
            Ok(result) => result,
            Err(_) => {
                self.give_up();
                Err(SendError::Ended)
            }
        }
    }

    fn give_up(&self) {
        let must_tell = self
            .shared
            .table()
            .give_up(self.id, CallError::DeadlineExceeded);
        if must_tell {
            self.shared.cancel(self.id);
        }
    }
}

impl<R: Request> Drop for Call<R> {
    fn drop(&mut self) {
        let must_tell = self.shared.table().forget(self.id);
        if must_tell {
            self.shared.cancel(self.id);
        }
    }
}
