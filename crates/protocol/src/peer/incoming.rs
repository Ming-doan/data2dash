use std::{marker::PhantomData, sync::Arc};

use bytes::Bytes;
use serde_json::value::to_raw_value;
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{Shared, inbox::Received, table::Next};
use crate::{
    limits::MAX_TEXT_BYTES,
    message::{Event, encode},
    request::{Failure, Request, SendError},
    transport::Frame,
};

/// A request that a handler works on.
pub struct Incoming<R: Request> {
    raw: RawIncoming,
    kind: PhantomData<fn() -> R>,
}

#[derive(Clone)]
pub(super) struct RawIncoming {
    pub shared: Arc<Shared>,
    pub id: Uuid,
    pub idempotency_key: Option<Uuid>,
    pub credit: Arc<Semaphore>,
    pub stop: CancellationToken,
}

/// The request ended while the handler waited. Handlers pass it on with `?`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("the request has ended")]
pub struct Stopped;

impl From<Stopped> for Failure {
    fn from(_: Stopped) -> Self {
        super::table::cancelled()
    }
}

impl From<SendError> for Failure {
    fn from(error: SendError) -> Self {
        match error {
            SendError::Ended => super::table::cancelled(),
            SendError::TooLarge => Self::new(Self::INTERNAL, "an event is too large"),
        }
    }
}

impl<R: Request> Incoming<R> {
    pub(super) fn new(raw: RawIncoming) -> Self {
        Self {
            raw,
            kind: PhantomData,
        }
    }

    /// The ID of the request, the same in the logs of both sides.
    pub fn id(&self) -> Uuid {
        self.raw.id
    }

    pub fn idempotency_key(&self) -> Option<Uuid> {
        self.raw.idempotency_key
    }

    /// Cancelled when nobody needs the answer any more: the other side cancelled the request, its
    /// time is over, or the connection is gone. The handler has one second to clean up, then it
    /// is dropped. Work outside of the handler, such as a query in a database, must watch this.
    pub fn stop(&self) -> &CancellationToken {
        &self.raw.stop
    }

    /// Waits while the other side reads more slowly than we send.
    pub async fn emit(&self, event: &R::Event) -> Result<(), SendError> {
        let data = to_raw_value(event).map_err(|_| SendError::TooLarge)?;
        let bytes = data.get().len();
        let id = self.raw.id;
        let text = encode(&Event { id, data });
        if text.len() > MAX_TEXT_BYTES {
            return Err(SendError::TooLarge);
        }
        self.raw
            .shared
            .send_item(&self.raw.credit, bytes, Frame::Text(text))
            .await
    }

    /// Sends output. It waits like `emit`.
    pub async fn send(&self, data: Bytes) -> Result<(), SendError> {
        self.raw
            .shared
            .send_data(&self.raw.credit, self.raw.id, data)
            .await
    }

    /// The next piece of input, or `None` when the input is complete.
    pub async fn receive(&self) -> Result<Option<Bytes>, Stopped> {
        loop {
            // The lock is released before anything waits.
            let next = self.raw.shared.table().next_of_served(self.raw.id);
            match next {
                Next::Item(Received::Data(data), credit) => {
                    self.raw.shared.report(self.raw.id, credit);
                    return Ok(Some(data));
                }
                // Events go only to the asking side.
                Next::Item(Received::Event(_), _) => {}
                Next::End(Ok(())) => return Ok(None),
                Next::End(Err(())) => return Err(Stopped),
                Next::Wait(wake) => wake.notified().await,
            }
        }
    }
}
