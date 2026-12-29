//! Rate limits for project invitation emails, bounded in memory per owner and per recipient.

use std::{hash::Hash, sync::Arc, time::Duration};

use governor::{
    Quota, RateLimiter,
    clock::{Clock, DefaultClock},
};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::{error::ApiError, features::accounts::CappedStore, http::rate_limit};

const MINUTE: Duration = Duration::from_secs(60);
const MAX_KEYS: usize = 100_000;

struct Limiter<K: Hash + Eq + Clone>(RateLimiter<K, CappedStore<K>, DefaultClock>);

impl<K: Hash + Eq + Clone> Limiter<K> {
    fn new(burst: u32, replenish: Duration, max_keys: usize) -> Self {
        let burst = burst.try_into().expect("burst must be non-zero");
        let quota = Quota::with_period(replenish)
            .expect("replenish must be non-zero")
            .allow_burst(burst);
        Self(RateLimiter::new(
            quota,
            CappedStore::new(max_keys),
            DefaultClock::default(),
        ))
    }

    fn check(&self, key: &K) -> Result<(), ApiError> {
        self.0.check_key(key).map_err(|refused| {
            let wait = refused.wait_time_from(self.0.clock().now());
            rate_limit::too_many_requests(wait.as_secs().max(1))
        })
    }

    fn sweep(&self) {
        self.0.retain_recent();
        self.0.shrink_to_fit();
    }
}

struct Inner {
    by_owner: Limiter<Uuid>,
    by_address: Limiter<[u8; 32]>,
}

impl Inner {
    fn sweep(&self) {
        self.by_owner.sweep();
        self.by_address.sweep();
    }
}

#[derive(Clone)]
pub struct MemberLimits(Arc<Inner>);

impl Default for MemberLimits {
    fn default() -> Self {
        Self::new()
    }
}

impl MemberLimits {
    pub fn new() -> Self {
        let inner = Arc::new(Inner {
            // One owner can invite a full project quickly, then one every 2 minutes.
            by_owner: Limiter::new(20, 2 * MINUTE, MAX_KEYS),
            // One email address receives at most 3 invites/resends in burst, then one per 20 min.
            by_address: Limiter::new(3, 20 * MINUTE, MAX_KEYS),
        });
        let weak = Arc::downgrade(&inner);
        tokio::spawn(async move {
            let mut ticks = tokio::time::interval(MINUTE);
            loop {
                ticks.tick().await;
                let Some(inner) = weak.upgrade() else {
                    break;
                };
                inner.sweep();
            }
        });
        Self(inner)
    }

    /// Checks per-owner limit first so an abusive owner cannot exhaust a recipient's quota.
    pub fn check_invite(&self, owner_id: Uuid, email: &str) -> Result<(), ApiError> {
        self.0.by_owner.check(&owner_id)?;
        let addr_hash: [u8; 32] = Sha256::digest(email.as_bytes()).into();
        self.0.by_address.check(&addr_hash)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn per_owner_and_per_address_limits_are_enforced() {
        let limits = MemberLimits::new();
        let owner_a = Uuid::now_v7();
        let owner_b = Uuid::now_v7();
        let target = "target@example.com";

        // Per-address limit allows 3 across owners.
        assert!(limits.check_invite(owner_a, target).is_ok());
        assert!(limits.check_invite(owner_a, target).is_ok());
        assert!(limits.check_invite(owner_b, target).is_ok());
        assert!(limits.check_invite(owner_b, target).is_err());

        // Owner B used 2 owner tokens above (1 succeeded, 1 hit per-address limit) and has 18 left.
        for i in 0..18 {
            let addr = format!("other{i}@example.com");
            assert!(limits.check_invite(owner_b, &addr).is_ok());
        }
        // Owner B's 21st invite hits the per-owner limit without burning the recipient's quota.
        assert!(limits.check_invite(owner_b, "fresh@example.com").is_err());
        assert!(limits.check_invite(owner_a, "fresh@example.com").is_ok());
    }
}
