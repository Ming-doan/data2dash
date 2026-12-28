//! Limits for each account. They count by email address, whether or not an account exists.
//!
//! A limit for an account alone would let a stranger lock its owner out. So logins are counted
//! for each account and network. Guesses from many networks only make the limit of each network
//! smaller, and a network that has not tried yet always has some attempts.

use std::{
    hash::Hash,
    net::IpAddr,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use governor::{
    DefaultKeyedRateLimiter, Quota, RateLimiter,
    clock::{Clock, DefaultClock},
};
use sha2::{Digest, Sha256};

use crate::{
    error::ApiError,
    http::{client_ip::ClientIp, rate_limit},
};

type Account = [u8; 32];

const MINUTE: Duration = Duration::from_secs(60);
/// Checks between two sweeps that forget accounts without recent requests.
const SWEEP_EVERY: usize = 1024;

struct Limiter<K: Hash + Eq + Clone>(DefaultKeyedRateLimiter<K>);

impl<K: Hash + Eq + Clone> Limiter<K> {
    /// Allows `burst` at once, then one more after each `replenish`.
    fn new(burst: u32, replenish: Duration) -> Self {
        let burst = burst.try_into().expect("the burst is not zero");
        let quota = Quota::with_period(replenish)
            .expect("the period is not zero")
            .allow_burst(burst);
        Self(RateLimiter::keyed(quota))
    }

    fn check(&self, key: &K) -> Result<(), ApiError> {
        self.0.check_key(key).map_err(|refused| {
            let wait = refused.wait_time_from(DefaultClock::default().now());
            rate_limit::too_many_requests(wait.as_secs().max(1))
        })
    }

    fn sweep(&self) {
        self.0.retain_recent();
        self.0.shrink_to_fit();
    }
}

struct Inner {
    /// Logins of one account from all networks together.
    guesses: Limiter<Account>,
    logins: Limiter<(Account, IpAddr)>,
    logins_under_attack: Limiter<(Account, IpAddr)>,
    confirmation_emails: Limiter<Account>,
    reset_emails: Limiter<Account>,
    checks: AtomicUsize,
}

#[derive(Clone)]
pub struct Limits(Arc<Inner>);

impl Limits {
    pub fn new() -> Self {
        Self(Arc::new(Inner {
            guesses: Limiter::new(100, Duration::from_secs(36)),
            logins: Limiter::new(10, Duration::from_secs(90)),
            logins_under_attack: Limiter::new(3, 5 * MINUTE),
            // A link from the first emails stays good while more are refused.
            confirmation_emails: Limiter::new(3, 20 * MINUTE),
            reset_emails: Limiter::new(3, 20 * MINUTE),
            checks: AtomicUsize::new(0),
        }))
    }

    /// Counts one attempt to prove the password of `email`.
    pub fn login(&self, email: &str, visitor: ClientIp) -> Result<(), ApiError> {
        let account = self.account(email);
        let limiter = match self.0.guesses.check(&account) {
            Ok(()) => &self.0.logins,
            Err(_) => &self.0.logins_under_attack,
        };
        limiter.check(&(account, visitor.network()))
    }

    /// Counts one email with a confirmation link or a notice about a registration.
    pub fn confirmation_email(&self, email: &str) -> Result<(), ApiError> {
        self.0.confirmation_emails.check(&self.account(email))
    }

    pub fn reset_email(&self, email: &str) -> Result<(), ApiError> {
        self.0.reset_emails.check(&self.account(email))
    }

    /// A hash, so that a long address takes no more room than a short one.
    fn account(&self, email: &str) -> Account {
        let inner = &self.0;
        if inner.checks.fetch_add(1, Ordering::Relaxed) % SWEEP_EVERY == SWEEP_EVERY - 1 {
            inner.guesses.sweep();
            inner.logins.sweep();
            inner.logins_under_attack.sweep();
            inner.confirmation_emails.sweep();
            inner.reset_emails.sweep();
        }
        Sha256::digest(email.as_bytes()).into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EMAIL: &str = "ada@example.com";

    fn network(number: u32) -> ClientIp {
        ClientIp(std::net::Ipv4Addr::from_bits(number).into())
    }

    fn attempts(limits: &Limits, visitor: ClientIp) -> usize {
        (0..20)
            .filter(|_| limits.login(EMAIL, visitor).is_ok())
            .count()
    }

    #[test]
    fn one_network_has_ten_attempts_at_one_account() {
        let limits = Limits::new();

        assert_eq!(attempts(&limits, network(1)), 10);
        assert!(limits.login("eve@example.com", network(1)).is_ok());
    }

    #[test]
    fn guesses_from_many_networks_never_lock_out_another_one() {
        let limits = Limits::new();

        for stranger in 1..=50 {
            attempts(&limits, network(stranger));
        }

        // Under attack each network gets fewer attempts, but never none.
        assert_eq!(attempts(&limits, network(1000)), 3);
        assert_eq!(attempts(&limits, network(2000)), 3);
    }
}
