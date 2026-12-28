//! The state of all requests of one connection. It has one lock and never waits.

use std::{collections::HashMap, sync::Arc};

use bytes::Bytes;
use serde_json::value::RawValue;
use tokio::sync::{Notify, Semaphore};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::inbox::{Inbox, Received};
use crate::{
    limits::{MAX_OPEN_REQUESTS, MAX_UNREAD_BYTES, WINDOW_BYTES},
    message::Violation,
    request::{CallError, Failure},
};

pub type Outcome = Result<Box<RawValue>, CallError>;

/// A request of ours at the other side.
struct Asked {
    inbox: Inbox,
    credit: Arc<Semaphore>,
    outcome: Option<Outcome>,
    /// The other side knows the request.
    sent: bool,
    /// The final message is still to come.
    open: bool,
    /// Our code still waits for the outcome.
    wanted: bool,
}

/// A request of the other side that we work on.
struct Served {
    inbox: Inbox,
    credit: Arc<Semaphore>,
    input_ended: bool,
    stop: CancellationToken,
    /// The error code for the final message, once the work has to stop.
    stopped: Option<&'static str>,
}

#[derive(Default)]
pub struct Table {
    asked: HashMap<Uuid, Asked>,
    served: HashMap<Uuid, Served>,
    /// Requests of ours without a final message.
    open: usize,
    /// Unread data of all requests.
    unread: usize,
    ended: bool,
}

/// What the reader of a stream finds.
pub enum Next<E> {
    Item(Received, Option<usize>),
    End(E),
    Wait(Arc<Notify>),
}

impl Asked {
    /// Only then the other side may send something for it. A final message ends the request, and
    /// what comes after it is dropped, although the reader may still take what came before.
    fn is_running(&self) -> bool {
        self.sent && self.open
    }

    /// Drops what is unread. The first outcome counts.
    fn finish(&mut self, outcome: Outcome) -> usize {
        self.credit.close();
        self.outcome = Some(outcome);
        self.inbox.close()
    }
}

impl Served {
    fn finish(&mut self, code: &'static str) -> usize {
        self.stopped.get_or_insert(code);
        self.credit.close();
        self.stop.cancel();
        self.inbox.close()
    }
}

/// Requests of ours.
impl Table {
    /// Returns the credit for the input of the request.
    pub fn ask(&mut self, id: Uuid) -> Result<Arc<Semaphore>, CallError> {
        if self.ended {
            return Err(CallError::Disconnected);
        }
        if self.open >= MAX_OPEN_REQUESTS {
            return Err(CallError::Busy);
        }
        self.open += 1;
        let credit = Arc::new(Semaphore::new(WINDOW_BYTES));
        self.asked.insert(
            id,
            Asked {
                inbox: Inbox::new(),
                credit: credit.clone(),
                outcome: None,
                sent: false,
                open: true,
                wanted: true,
            },
        );
        Ok(credit)
    }

    /// Called right before the request leaves, so that no answer can come earlier.
    pub fn mark_sent(&mut self, id: Uuid) {
        if let Some(asked) = self.asked.get_mut(&id) {
            asked.sent = true;
        }
    }

    pub fn next_of_asked(&mut self, id: Uuid) -> Next<Outcome> {
        let Some(asked) = self.asked.get_mut(&id) else {
            return Next::End(Err(CallError::Disconnected));
        };
        if let Some((item, cost, credit)) = asked.inbox.take() {
            self.unread -= cost;
            return Next::Item(item, credit.filter(|_| asked.open));
        }
        match &asked.outcome {
            Some(outcome) => Next::End(outcome.clone()),
            None => Next::Wait(asked.inbox.wake.clone()),
        }
    }

    /// Our side ends the request with `error`. Returns whether the other side must be told.
    pub fn give_up(&mut self, id: Uuid, error: CallError) -> bool {
        let Some(asked) = self.asked.get_mut(&id) else {
            return false;
        };
        if asked.outcome.is_some() {
            return false;
        }
        self.unread -= asked.finish(Err(error));
        asked.is_running()
    }

    /// Nobody waits for the outcome any more. Returns whether the other side must be told.
    pub fn forget(&mut self, id: Uuid) -> bool {
        let must_tell = self.give_up(id, CallError::Failed(cancelled()));
        if let Some(asked) = self.asked.get_mut(&id) {
            asked.wanted = false;
            self.unread -= asked.inbox.close();
            if asked.open && !asked.sent {
                asked.open = false;
                self.open -= 1;
            }
            if !asked.open {
                self.asked.remove(&id);
            }
        }
        must_tell
    }

    /// The final message of the other side.
    pub fn finished(&mut self, id: Uuid, outcome: Outcome) {
        let Some(asked) = running(&mut self.asked, id) else {
            return;
        };
        asked.open = false;
        self.open -= 1;
        if !asked.wanted {
            self.asked.remove(&id);
            return;
        }
        asked.credit.close();
        if asked.outcome.is_none() {
            // What arrived before is still there for the reader.
            asked.outcome = Some(outcome);
            asked.inbox.wake.notify_one();
        }
    }
}

/// Requests of the other side.
impl Table {
    /// Returns the credit for events and output, and the signal to stop.
    pub fn serve(&mut self, id: Uuid) -> Result<(Arc<Semaphore>, CancellationToken), Violation> {
        if self.served.contains_key(&id) || self.asked.contains_key(&id) {
            return Err(Violation::RepeatedId);
        }
        if self.served.len() >= MAX_OPEN_REQUESTS {
            return Err(Violation::TooManyRequests);
        }
        let credit = Arc::new(Semaphore::new(WINDOW_BYTES));
        let stop = CancellationToken::new();
        self.served.insert(
            id,
            Served {
                inbox: Inbox::new(),
                credit: credit.clone(),
                input_ended: false,
                stop: stop.clone(),
                stopped: None,
            },
        );
        Ok((credit, stop))
    }

    /// `End(Ok)` is the end of the input, `End(Err)` the end of the request.
    pub fn next_of_served(&mut self, id: Uuid) -> Next<Result<(), ()>> {
        let Some(served) = self.served.get_mut(&id) else {
            return Next::End(Err(()));
        };
        if served.stopped.is_some() {
            return Next::End(Err(()));
        }
        if let Some((item, cost, credit)) = served.inbox.take() {
            self.unread -= cost;
            return Next::Item(item, credit.filter(|_| !served.input_ended));
        }
        if served.input_ended {
            return Next::End(Ok(()));
        }
        Next::Wait(served.inbox.wake.clone())
    }

    /// Tells the handler to stop. The first code counts.
    pub fn stop(&mut self, id: Uuid, code: &'static str) {
        if let Some(served) = self.served.get_mut(&id) {
            self.unread -= served.finish(code);
        }
    }

    /// Why the handler had to stop, if it had to.
    pub fn stopped(&self, id: Uuid) -> Option<&'static str> {
        self.served.get(&id).and_then(|served| served.stopped)
    }

    /// The final message is on its way.
    pub fn served(&mut self, id: Uuid) {
        if let Some(mut served) = self.served.remove(&id) {
            self.unread -= served.finish(Failure::CANCELLED);
        }
    }
}

fn running(asked: &mut HashMap<Uuid, Asked>, id: Uuid) -> Option<&mut Asked> {
    asked.get_mut(&id).filter(|asked| asked.is_running())
}

/// Streams in both directions. What belongs to no running request is dropped, because messages
/// cross on the way with a cancel or an early answer.
impl Table {
    pub fn event(&mut self, id: Uuid, data: Box<RawValue>) -> Result<Option<Uuid>, Violation> {
        if let Some(asked) = running(&mut self.asked, id) {
            self.unread += asked.inbox.put(Received::Event(data))?;
        }
        Ok(self.make_room())
    }

    pub fn data(&mut self, id: Uuid, data: Bytes, last: bool) -> Result<Option<Uuid>, Violation> {
        let is_empty_end = last && data.is_empty();
        let inbox = if let Some(asked) = running(&mut self.asked, id) {
            Some(&mut asked.inbox)
        } else if let Some(served) = self.served.get_mut(&id) {
            if served.input_ended && served.stopped.is_none() {
                return Err(Violation::WrongPlace("data"));
            }
            served.input_ended = last;
            Some(&mut served.inbox)
        } else {
            None
        };
        if let Some(inbox) = inbox {
            if is_empty_end {
                inbox.wake.notify_one();
            } else {
                self.unread += inbox.put(Received::Data(data))?;
            }
        }
        Ok(self.make_room())
    }

    pub fn credit(&mut self, id: Uuid, bytes: u64) -> Result<(), Violation> {
        let credit = match (running(&mut self.asked, id), self.served.get(&id)) {
            (Some(asked), _) => &asked.credit,
            (_, Some(served)) => &served.credit,
            _ => return Ok(()),
        };
        if credit.is_closed() {
            return Ok(());
        }
        // Checked first, because a semaphore panics when it gets too much.
        let bytes = usize::try_from(bytes).map_err(|_| Violation::TooMuchCredit)?;
        if bytes > WINDOW_BYTES - credit.available_permits().min(WINDOW_BYTES) {
            return Err(Violation::TooMuchCredit);
        }
        credit.add_permits(bytes);
        Ok(())
    }

    /// Ends the request with the most unread data when all together have too much. Returns the
    /// request of ours that the other side must stop.
    fn make_room(&mut self) -> Option<Uuid> {
        if self.unread <= MAX_UNREAD_BYTES {
            return None;
        }
        let asked = self.asked.iter().map(|(id, it)| (it.inbox.unread(), *id));
        let served = self.served.iter().map(|(id, it)| (it.inbox.unread(), *id));
        let (_, slowest) = asked.chain(served).max()?;
        self.stop(slowest, Failure::OVERLOADED);
        let asked = self.asked.get_mut(&slowest)?;
        // Replaces an outcome that nobody read, because its events and data are gone.
        self.unread -= asked.finish(Err(CallError::TooSlow));
        asked.open.then_some(slowest)
    }

    /// The connection is gone: every open request fails, and all work for the other side stops.
    pub fn end(&mut self) {
        self.ended = true;
        for asked in self.asked.values_mut() {
            if asked.outcome.is_none() {
                self.unread -= asked.finish(Err(CallError::Disconnected));
            }
        }
        for served in self.served.values_mut() {
            self.unread -= served.finish(Failure::CANCELLED);
        }
    }
}

pub fn cancelled() -> Failure {
    Failure::new(Failure::CANCELLED, "the request was cancelled")
}

#[cfg(test)]
mod tests {
    use serde_json::value::to_raw_value;

    use super::*;

    #[test]
    fn nothing_is_accepted_for_a_request_that_was_not_sent() {
        let mut table = Table::default();
        let id = Uuid::now_v7();
        let credit = table.ask(id).unwrap();
        let json = || to_raw_value(&1).unwrap();

        table.event(id, json()).unwrap();
        table.data(id, Bytes::from_static(b"early"), false).unwrap();
        table.credit(id, u64::MAX).unwrap();
        table.finished(id, Ok(json()));

        assert!(matches!(table.next_of_asked(id), Next::Wait(_)));
        assert_eq!(credit.available_permits(), WINDOW_BYTES);
        assert_eq!((table.open, table.unread), (1, 0));

        table.mark_sent(id);
        table.finished(id, Ok(json()));
        assert!(matches!(table.next_of_asked(id), Next::End(Ok(_))));
    }
}
