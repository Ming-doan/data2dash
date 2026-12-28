//! Reads what the other side sends, and works on its requests. Reading never waits for anybody,
//! so that a slow handler or consumer cannot hold up other requests.

use std::{panic::AssertUnwindSafe, sync::Arc, time::Duration};

use futures_util::FutureExt;
use serde_json::value::RawValue;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{Shared, incoming::RawIncoming, table::cancelled};
use crate::{
    chunk::Chunk,
    limits::{CANCEL_GRACE, MAX_TEXT_BYTES, MAX_TIMEOUT},
    message::{Done, Failed, Message, Open, Violation, encode},
    request::{CallError, Failure},
    transport::Frame,
};

impl Shared {
    pub(super) fn receive_text(self: &Arc<Self>, text: &str) -> Result<(), Violation> {
        let Some(message) = Message::decode(text)? else {
            tracing::debug!("ignored a message of an unknown type");
            return Ok(());
        };
        match message {
            Message::Open(open) => {
                let (credit, stop) = self.table().serve(open.id)?;
                let incoming = RawIncoming {
                    shared: self.clone(),
                    id: open.id,
                    idempotency_key: open.idempotency_key,
                    credit,
                    stop,
                };
                tokio::spawn(serve(open, incoming));
            }
            Message::Event(event) => {
                let slowest = self.table().event(event.id, event.data)?;
                self.cancel_slowest(slowest);
            }
            Message::Done(done) => self.table().finished(done.id, Ok(done.answer)),
            Message::Failed(failed) => self
                .table()
                .finished(failed.id, Err(CallError::Failed(failed.error))),
            Message::Cancel(cancel) => self.table().stop(cancel.id, Failure::CANCELLED),
            Message::Credit(credit) => self.table().credit(credit.id, credit.bytes)?,
            Message::Hello(_) | Message::Auth(_) | Message::Welcome(_) | Message::Refused(_) => {
                return Err(Violation::WrongPlace(message.type_name()));
            }
        }
        Ok(())
    }

    pub(super) fn receive_binary(&self, frame: &[u8]) -> Result<(), Violation> {
        if let Some(chunk) = Chunk::decode(frame)? {
            let slowest = self.table().data(chunk.id, chunk.data, chunk.last)?;
            self.cancel_slowest(slowest);
        }
        Ok(())
    }

    fn cancel_slowest(&self, slowest: Option<Uuid>) {
        if let Some(id) = slowest {
            tracing::warn!(%id, "cancelled a request, because its data is read too slowly");
            self.cancel(id);
        }
    }
}

async fn serve(open: Open, incoming: RawIncoming) {
    let Open {
        id,
        kind,
        params,
        timeout_ms,
        ..
    } = open;
    let started = Instant::now();
    let deadline = started + Duration::from_millis(timeout_ms).min(MAX_TIMEOUT);
    let shared = incoming.shared.clone();
    let stop = incoming.stop.clone();

    let handlers = shared.handlers.clone();
    let work = AssertUnwindSafe(handlers.answer(&kind, params, incoming)).catch_unwind();
    let result = tokio::select! {
        result = work => result.unwrap_or_else(|_| {
            Err(Failure::new(Failure::INTERNAL, "the handler panicked"))
        }),
        () = out_of_time(&shared, id, deadline, &stop) => Err(cancelled()),
    };

    let stopped = shared.table().stopped(id);
    let result = match stopped {
        Some(code) => Err(Failure::new(code, "the request was stopped")),
        None => result,
    };
    tracing::debug!(
        %id,
        // Text from the other side, so it is written as a quoted value.
        kind = ?kind.chars().take(64).collect::<String>(),
        milliseconds = started.elapsed().as_millis() as u64,
        error = result.as_ref().err().map(|error| &*error.code),
        "a request ended"
    );
    // The place in the table is free only when there is room for the answer, so the other side
    // cannot pile up answers. It is free before the answer leaves, because the next request may
    // follow at once.
    let last = Frame::Text(last_message(id, result));
    let free = || shared.table().served(id);
    let _ = shared.outbox.send_after(last, free).await;
}

/// Returns when a handler was told to stop and did not end in time.
async fn out_of_time(shared: &Shared, id: Uuid, deadline: Instant, stop: &CancellationToken) {
    tokio::select! {
        () = stop.cancelled() => {}
        () = tokio::time::sleep_until(deadline) => {
            shared.table().stop(id, Failure::DEADLINE_EXCEEDED);
        }
    }
    tokio::time::sleep(CANCEL_GRACE).await;
}

fn last_message(id: Uuid, result: Result<Box<RawValue>, Failure>) -> String {
    let text = match result {
        Ok(answer) => encode(&Done { id, answer }),
        Err(error) => encode(&Failed { id, error }),
    };
    if text.len() <= MAX_TEXT_BYTES {
        return text;
    }
    let error = Failure::new(Failure::INTERNAL, "the answer is too large");
    encode(&Failed { id, error })
}
