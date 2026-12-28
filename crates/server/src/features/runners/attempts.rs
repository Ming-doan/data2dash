//! How often anybody may try a pairing code. Logins of paired runners are not counted.

use std::{net::IpAddr, num::NonZeroU32, sync::Arc, time::Duration};

use governor::{DefaultKeyedRateLimiter, Quota, RateLimiter};

use crate::http::client_ip::ClientIp;

const BURST: u32 = 10;
const REPLENISH: Duration = Duration::from_secs(30);

/// Counts the attempts of each address. There is no limit for all addresses together: whoever
/// has many addresses would use it up and keep everybody else from pairing. What makes guessing
/// hopeless is the randomness of the codes, see `docs/pairing.md`.
pub struct Attempts(Arc<DefaultKeyedRateLimiter<IpAddr>>);

impl Attempts {
    pub fn new() -> Self {
        let burst = NonZeroU32::new(BURST).expect("the burst is not zero");
        let quota = Quota::with_period(REPLENISH)
            .expect("the period is not zero")
            .allow_burst(burst);
        let limiter = Arc::new(RateLimiter::keyed(quota));
        forget_idle_addresses(&limiter);
        Self(limiter)
    }

    pub fn take(&self, address: ClientIp) -> bool {
        self.0.check_key(&address.network()).is_ok()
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
}
