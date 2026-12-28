//! The state of a keyed limiter, with an upper number of keys. A limiter cannot grow without
//! end, and a flood of new keys must not lock anybody out: a full store forgets keys, it never
//! refuses one.

use std::{
    collections::HashMap,
    hash::Hash,
    sync::{Mutex, MutexGuard, PoisonError},
};

use governor::{
    nanos::Nanos,
    state::{StateStore, keyed::ShrinkableKeyedStateStore},
};

pub struct CappedStore<K> {
    max: usize,
    /// For each key, the time at which its whole limit is free again.
    keys: Mutex<HashMap<K, Nanos>>,
}

impl<K> CappedStore<K> {
    pub fn new(max: usize) -> Self {
        Self {
            max,
            keys: Mutex::default(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<K, Nanos>> {
        self.keys.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Frees a tenth of the places or more. The keys that go are those that used the least of their
/// limit, such as the ones of a flood. A limit that is used up is the last to be forgotten.
fn forget_least_used<K>(keys: &mut HashMap<K, Nanos>) {
    let mut times: Vec<Nanos> = keys.values().copied().collect();
    let tenth = times.len() / 10;
    let (_, &mut last, _) = times.select_nth_unstable(tenth);
    keys.retain(|_, time| *time > last);
}

impl<K: Hash + Eq + Clone> StateStore for CappedStore<K> {
    type Key = K;

    fn measure_and_replace<T, F, E>(&self, key: &K, decide: F) -> Result<T, E>
    where
        F: Fn(Option<Nanos>) -> Result<(T, Nanos), E>,
    {
        let mut keys = self.lock();
        let seen = keys.get(key).copied();
        let (answer, next) = decide(seen)?;
        if seen.is_none() && keys.len() >= self.max {
            forget_least_used(&mut keys);
        }
        keys.insert(key.clone(), next);
        Ok(answer)
    }
}

impl<K: Hash + Eq + Clone> ShrinkableKeyedStateStore<K> for CappedStore<K> {
    fn retain_recent(&self, drop_below: Nanos) {
        self.lock().retain(|_, time| *time > drop_below);
    }

    fn shrink_to_fit(&self) {
        self.lock().shrink_to_fit();
    }

    fn len(&self) -> usize {
        self.lock().len()
    }

    fn is_empty(&self) -> bool {
        self.lock().is_empty()
    }
}
