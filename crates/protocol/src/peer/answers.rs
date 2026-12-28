//! Remembers the answers to requests with an idempotency key, so that a repeated request gets the
//! same answer and does not do its work twice. It is kept in memory: after a restart the work of
//! a repeated request is done again.

use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex, PoisonError},
};

use serde_json::value::RawValue;
use uuid::Uuid;

use crate::request::Failure;

const MAX_ANSWERS: usize = 1000;
const MAX_BYTES: usize = 4 * 1024 * 1024;

type Key = (&'static str, Uuid);
/// Locked while the work runs. A repeated request waits for it.
type Slot = Arc<tokio::sync::Mutex<Option<Box<RawValue>>>>;

#[derive(Default)]
pub struct Answers {
    known: Mutex<Known>,
}

#[derive(Default)]
struct Known {
    slots: HashMap<Key, Slot>,
    /// Finished work with the size of its answer, oldest first.
    finished: VecDeque<(Key, usize)>,
    bytes: usize,
}

/// Removes the slot when the work failed or was cancelled, so that it can be tried again.
struct Running<'a> {
    answers: &'a Answers,
    key: Key,
    slot: Slot,
}

impl Answers {
    pub async fn once<W>(
        &self,
        key: Key,
        work: impl FnOnce() -> W,
    ) -> Result<Box<RawValue>, Failure>
    where
        W: Future<Output = Result<Box<RawValue>, Failure>>,
    {
        let running = Running {
            slot: self.with(|known| known.slots.entry(key).or_default().clone()),
            answers: self,
            key,
        };
        let mut answer = running.slot.lock().await;
        if let Some(answer) = &*answer {
            return Ok(answer.clone());
        }
        let new = work().await?;
        *answer = Some(new.clone());
        self.with(|known| known.finish(key, new.get().len()));
        Ok(new)
    }

    fn with<T>(&self, change: impl FnOnce(&mut Known) -> T) -> T {
        change(&mut self.known.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

impl Drop for Running<'_> {
    fn drop(&mut self) {
        self.answers.with(|known| {
            // Two owners are the table and this value: nobody else waits for the slot.
            let is_last = Arc::strong_count(&self.slot) == 2;
            let is_empty = self.slot.try_lock().is_ok_and(|answer| answer.is_none());
            if is_last && is_empty {
                known.slots.remove(&self.key);
            }
        });
    }
}

impl Known {
    fn finish(&mut self, key: Key, bytes: usize) {
        self.finished.push_back((key, bytes));
        self.bytes += bytes;
        while self.finished.len() > MAX_ANSWERS || self.bytes > MAX_BYTES {
            let Some((oldest, bytes)) = self.finished.pop_front() else {
                return;
            };
            self.bytes -= bytes;
            self.slots.remove(&oldest);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use serde_json::value::to_raw_value;

    use super::*;

    async fn run(answers: &Answers, key: u128, count: &AtomicUsize, works: bool) -> Option<String> {
        let work = async || {
            count.fetch_add(1, Ordering::Relaxed);
            tokio::task::yield_now().await;
            if works {
                Ok(to_raw_value("done").unwrap())
            } else {
                Err(Failure::new("broken", ""))
            }
        };
        let answer = answers.once(("test", Uuid::from_u128(key)), work).await;
        answer.ok().map(|answer| answer.get().to_owned())
    }

    #[tokio::test]
    async fn a_repeated_request_waits_and_gets_the_same_answer() {
        let (answers, count) = (Answers::default(), AtomicUsize::new(0));

        let (first, second) = tokio::join!(
            run(&answers, 1, &count, true),
            run(&answers, 1, &count, true)
        );

        assert_eq!(first.as_deref(), Some(r#""done""#));
        assert_eq!(first, second);
        assert_eq!(count.load(Ordering::Relaxed), 1);
    }

    #[tokio::test]
    async fn failed_work_can_be_tried_again_and_leaves_nothing_behind() {
        let (answers, count) = (Answers::default(), AtomicUsize::new(0));

        assert_eq!(run(&answers, 1, &count, false).await, None);
        assert!(answers.with(|known| known.slots.is_empty()));
        assert!(run(&answers, 1, &count, true).await.is_some());

        assert_eq!(count.load(Ordering::Relaxed), 2);
    }

    #[tokio::test]
    async fn only_the_latest_answers_are_kept() {
        let (answers, count) = (Answers::default(), AtomicUsize::new(0));

        for key in 0..MAX_ANSWERS as u128 + 5 {
            run(&answers, key, &count, true).await;
        }

        answers.with(|known| {
            assert_eq!(known.slots.len(), MAX_ANSWERS);
            assert_eq!(known.finished.len(), MAX_ANSWERS);
        });
    }
}
