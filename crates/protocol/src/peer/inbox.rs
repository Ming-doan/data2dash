use std::{collections::VecDeque, sync::Arc};

use bytes::Bytes;
use serde_json::value::RawValue;
use tokio::sync::Notify;

use crate::{
    limits::{CREDIT_STEP, WINDOW_BYTES, cost},
    message::Violation,
};

pub enum Received {
    Event(Box<RawValue>),
    Data(Bytes),
}

impl Received {
    fn cost(&self) -> usize {
        cost(match self {
            Self::Event(data) => data.get().len(),
            Self::Data(data) => data.len(),
        })
    }
}

/// What one request received and nobody read yet.
pub struct Inbox {
    items: VecDeque<Received>,
    /// The cost of `items`.
    unread: usize,
    /// What the sender may still send.
    window: usize,
    /// What was read and not yet reported to the sender.
    unreported: usize,
    /// After this, what arrives is dropped.
    closed: bool,
    pub wake: Arc<Notify>,
}

impl Inbox {
    pub fn new() -> Self {
        Self {
            items: VecDeque::new(),
            unread: 0,
            window: WINDOW_BYTES,
            unreported: 0,
            closed: false,
            wake: Arc::new(Notify::new()),
        }
    }

    pub fn unread(&self) -> usize {
        self.unread
    }

    /// Returns by how much the unread data grew.
    pub fn put(&mut self, item: Received) -> Result<usize, Violation> {
        if self.closed {
            return Ok(0);
        }
        let cost = item.cost();
        self.window = self
            .window
            .checked_sub(cost)
            .ok_or(Violation::WindowExceeded)?;
        self.unread += cost;
        self.items.push_back(item);
        self.wake.notify_one();
        Ok(cost)
    }

    /// The next item with its cost, and the credit to report, if it is time.
    pub fn take(&mut self) -> Option<(Received, usize, Option<usize>)> {
        let item = self.items.pop_front()?;
        let cost = item.cost();
        self.unread -= cost;
        self.unreported += cost;
        let credit = (self.unreported >= CREDIT_STEP).then(|| {
            self.window += self.unreported;
            std::mem::take(&mut self.unreported)
        });
        Some((item, cost, credit))
    }

    /// Drops everything and returns how much it was.
    pub fn close(&mut self) -> usize {
        self.closed = true;
        self.items = VecDeque::new();
        self.wake.notify_one();
        std::mem::take(&mut self.unread)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::limits::{MAX_FRAME_BYTES, MIN_ITEM_COST};

    fn data(bytes: usize) -> Received {
        Received::Data(Bytes::from(vec![0; bytes]))
    }

    #[test]
    fn small_items_fill_the_window_by_their_number() {
        let mut inbox = Inbox::new();

        for _ in 0..WINDOW_BYTES / MIN_ITEM_COST {
            inbox.put(data(1)).unwrap();
        }

        assert_eq!(inbox.put(data(1)), Err(Violation::WindowExceeded));
    }

    #[test]
    fn a_reader_who_keeps_up_never_blocks_the_largest_frame() {
        let mut inbox = Inbox::new();
        let mut credit = WINDOW_BYTES;

        for bytes in [1, CREDIT_STEP - 1, MIN_ITEM_COST, MAX_FRAME_BYTES, 7]
            .into_iter()
            .cycle()
            .take(1000)
        {
            assert!(credit >= MAX_FRAME_BYTES);
            credit -= cost(bytes);
            inbox.put(data(bytes)).unwrap();
            let (_, _, reported) = inbox.take().unwrap();
            credit += reported.unwrap_or(0);
        }
        assert_eq!(inbox.unread(), 0);
    }
}
