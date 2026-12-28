//! The engine of one connection. It is the same on both sides, so either side can ask the other.

mod answers;
mod call;
mod connection;
mod handlers;
mod inbox;
mod incoming;
mod outbox;
mod serve;
mod table;

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use bytes::Bytes;
use serde_json::value::to_raw_value;
use tokio::{
    sync::{Semaphore, watch},
    time::Instant,
};
use uuid::Uuid;

pub use self::{
    call::{Call, Item},
    connection::{Connection, Ended},
    handlers::Handlers,
    incoming::{Incoming, Stopped},
};
use self::{outbox::Outbox, table::Table};
use crate::{
    chunk::Chunk,
    limits::{MAX_FRAME_BYTES, MAX_TEXT_BYTES, MAX_TIMEOUT, PIECE_BYTES, Timing, cost},
    message::{Cancel, Credit, Open, encode},
    request::{CallError, Request, SendError},
    transport::{CloseReason, Frame, Transport},
};

/// Asks the other side. Clones share one connection.
#[derive(Clone)]
pub struct Peer {
    shared: Arc<Shared>,
    version: u32,
}

/// What the parts of one connection have in common.
struct Shared {
    table: Mutex<Table>,
    outbox: Outbox,
    handlers: Arc<Handlers>,
    close: watch::Sender<Option<CloseReason>>,
}

impl Peer {
    /// Takes over a websocket after the handshake. Nothing happens until `Connection::run` runs.
    pub fn new(
        transport: Transport,
        version: u32,
        handlers: Arc<Handlers>,
        timing: Timing,
    ) -> (Self, Connection) {
        let (outbox, queued) = Outbox::new();
        let shared = Arc::new(Shared {
            table: Mutex::default(),
            outbox,
            handlers,
            close: watch::Sender::new(None),
        });
        let connection = Connection::new(shared.clone(), transport, queued, timing);
        (Self { shared, version }, connection)
    }

    /// The protocol version of this connection.
    pub fn version(&self) -> u32 {
        self.version
    }

    /// Sends a request. Dropping the `Call` cancels the request at the other side.
    pub async fn call<R: Request>(
        &self,
        request: R,
        timeout: std::time::Duration,
    ) -> Result<Call<R>, CallError> {
        let timeout = timeout.min(MAX_TIMEOUT);
        let id = Uuid::now_v7();
        let text = encode(&Open {
            id,
            kind: R::KIND.into(),
            idempotency_key: request.idempotency_key(),
            params: to_raw_value(&request).map_err(|_| CallError::TooLarge)?,
            timeout_ms: timeout.as_millis() as u64,
        });
        if text.len() > MAX_TEXT_BYTES {
            return Err(CallError::TooLarge);
        }
        let credit = self.shared.table().ask(id)?;
        let call = Call::new(self.shared.clone(), id, credit, Instant::now() + timeout);
        call.open(text).await?;
        Ok(call)
    }

    /// Ends the connection. Open requests fail.
    pub fn close(&self, reason: CloseReason) {
        self.shared.close(reason);
    }
}

impl Shared {
    fn table(&self) -> MutexGuard<'_, Table> {
        self.table.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn cancel(&self, id: Uuid) {
        self.outbox.push(Frame::Text(encode(&Cancel { id })));
    }

    fn report(&self, id: Uuid, credit: Option<usize>) {
        if let Some(bytes) = credit {
            let bytes = bytes as u64;
            self.outbox.push(Frame::Text(encode(&Credit { id, bytes })));
        }
    }

    fn close(&self, reason: CloseReason) {
        self.close.send_modify(|first| {
            first.get_or_insert(reason);
        });
    }

    async fn closed(&self) -> CloseReason {
        let mut reasons = self.close.subscribe();
        let reason = reasons.wait_for(Option::is_some).await;
        let reason = reason.expect("the sender lives as long as `self`").clone();
        reason.expect("this was waited for")
    }

    /// The connection is over: open requests fail and handlers stop.
    fn end(&self) {
        self.table().end();
        self.outbox.close();
    }

    /// Sends one event or piece of data when the window has room for it.
    async fn send_item(
        &self,
        credit: &Semaphore,
        bytes: usize,
        frame: Frame,
    ) -> Result<(), SendError> {
        debug_assert!(bytes < MAX_FRAME_BYTES);
        let used = credit
            .acquire_many(cost(bytes) as u32)
            .await
            .map_err(|_| SendError::Ended)?;
        self.outbox.send(frame).await?;
        // Only now, so that a caller who gives up while it waits takes nothing from the window.
        used.forget();
        Ok(())
    }

    async fn send_data(
        &self,
        credit: &Semaphore,
        id: Uuid,
        mut data: Bytes,
    ) -> Result<(), SendError> {
        while !data.is_empty() {
            let piece = data.split_to(data.len().min(PIECE_BYTES));
            let bytes = piece.len();
            let chunk = Chunk {
                id,
                last: false,
                data: piece,
            };
            self.send_item(credit, bytes, Frame::Binary(chunk.encode()))
                .await?;
        }
        Ok(())
    }
}
