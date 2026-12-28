//! Limits on connections that stay open, such as websockets. Each kind of connection has its own
//! `ConnectionLimits`.

use std::{
    collections::HashMap,
    hash::Hash,
    net::IpAddr,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use axum::http::StatusCode;

use super::client_ip::ClientIp;
use crate::error::ApiError;

/// Allows `max` open connections for each key. `Limit<()>` counts all of them together.
#[derive(Clone)]
pub struct Limit<K: Hash + Eq + Copy> {
    max: usize,
    open: Arc<Mutex<HashMap<K, usize>>>,
}

/// One open connection. Dropping it frees its place.
pub struct Slot<K: Hash + Eq + Copy> {
    key: K,
    open: Arc<Mutex<HashMap<K, usize>>>,
}

impl<K: Hash + Eq + Copy> Limit<K> {
    pub fn new(max: usize) -> Self {
        Self {
            max,
            open: Arc::default(),
        }
    }

    pub fn take(&self, key: K) -> Option<Slot<K>> {
        let mut open = lock(&self.open);
        let count = open.entry(key).or_default();
        if *count >= self.max {
            return None;
        }
        *count += 1;
        Some(Slot {
            key,
            open: self.open.clone(),
        })
    }
}

impl<K: Hash + Eq + Copy> Drop for Slot<K> {
    fn drop(&mut self) {
        let mut open = lock(&self.open);
        if let Some(count) = open.get_mut(&self.key) {
            *count -= 1;
            if *count == 0 {
                open.remove(&self.key);
            }
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The limits of one kind of connection: in total and for each visitor address.
#[derive(Clone)]
pub struct ConnectionLimits {
    total: Limit<()>,
    per_address: Limit<IpAddr>,
}

/// Held for as long as the connection is open.
pub struct ConnectionSlot {
    _total: Slot<()>,
    _address: Slot<IpAddr>,
}

impl ConnectionLimits {
    pub fn new(total: usize, per_address: usize) -> Self {
        Self {
            total: Limit::new(total),
            per_address: Limit::new(per_address),
        }
    }

    /// Refuses with 429 when the visitor has too many, and with 503 when the server is full.
    pub fn take(&self, visitor: ClientIp) -> Result<ConnectionSlot, ApiError> {
        let refuse = |status| ApiError::new(status, "too_many_connections");
        let address = self
            .per_address
            .take(visitor.network())
            .ok_or_else(|| refuse(StatusCode::TOO_MANY_REQUESTS))?;
        let total = self.total.take(()).ok_or_else(|| {
            tracing::warn!("the server has as many connections as it allows");
            refuse(StatusCode::SERVICE_UNAVAILABLE)
        })?;
        Ok(ConnectionSlot {
            _total: total,
            _address: address,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dropped_slot_frees_its_place_and_leaves_nothing_behind() {
        let limit = Limit::new(2);
        let first = limit.take("a").unwrap();
        let _second = limit.take("a").unwrap();

        assert!(limit.take("a").is_none());
        assert!(limit.take("b").is_some());
        drop(first);
        assert!(limit.take("a").is_some());

        drop(_second);
        assert!(lock(&limit.open).is_empty());
    }
}
