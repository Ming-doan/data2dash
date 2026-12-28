//! How often anybody may try a pairing code. Logins of paired runners are not counted.

use std::{net::IpAddr, num::NonZeroU32, sync::Arc, time::Duration};

use governor::{DefaultDirectRateLimiter, DefaultKeyedRateLimiter, Quota, RateLimiter};

use crate::http::client_ip::ClientIp;

/// One address: ten at once, then one every 30 seconds.
const PER_ADDRESS: u32 = 10;
const PER_ADDRESS_REPLENISH: Duration = Duration::from_secs(30);
/// All addresses together: 200 at once, then two a second. With 1,000 open codes, somebody who
/// always guesses this fast needs millions of years for one hit.
const TOTAL: u32 = 200;
const TOTAL_REPLENISH: Duration = Duration::from_millis(500);

pub struct Attempts {
    per_address: Arc<DefaultKeyedRateLimiter<IpAddr>>,
    total: DefaultDirectRateLimiter,
}

fn quota(burst: u32, replenish: Duration) -> Quota {
    let burst = NonZeroU32::new(burst).expect("the burst is not zero");
    Quota::with_period(replenish)
        .expect("the period is not zero")
        .allow_burst(burst)
}

impl Attempts {
    pub fn new() -> Self {
        let per_address = quota(PER_ADDRESS, PER_ADDRESS_REPLENISH);
        let per_address = Arc::new(RateLimiter::keyed(per_address));
        forget_idle_addresses(&per_address);
        Self {
            per_address,
            total: RateLimiter::direct(quota(TOTAL, TOTAL_REPLENISH)),
        }
    }

    /// Counts one attempt. The address comes first, so that one address alone cannot use up the
    /// total.
    pub fn take(&self, address: ClientIp) -> bool {
        self.per_address.check_key(&address.network()).is_ok() && self.total.check().is_ok()
    }
}

fn forget_idle_addresses(limiter: &Arc<DefaultKeyedRateLimiter<IpAddr>>) {
    let limiter = Arc::downgrade(limiter);
    tokio::spawn(async move {
        let mut ticks = tokio::time::interval(Duration::from_secs(60));
        loop {
            ticks.tick().await;
            let Some(limiter) = limiter.upgrade() else {
                break;
            };
            limiter.retain_recent();
            limiter.shrink_to_fit();
        }
    });
}

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;

    use super::*;

    fn tries(attempts: &Attempts, address: u32, count: usize) -> usize {
        let address = ClientIp(Ipv4Addr::from_bits(address).into());
        (0..count).filter(|_| attempts.take(address)).count()
    }

    #[tokio::test]
    async fn one_address_has_few_attempts_and_leaves_the_others_theirs() {
        let attempts = Attempts::new();

        assert_eq!(tries(&attempts, 1, 1000), 10);
        assert_eq!(tries(&attempts, 2, 1000), 10);
    }

    #[tokio::test]
    async fn all_addresses_together_have_a_limit() {
        let attempts = Attempts::new();

        let allowed: usize = (0..1000).map(|address| tries(&attempts, address, 1)).sum();

        // A few more may come free while the test runs.
        assert!((200..220).contains(&allowed), "{allowed}");
    }
}
