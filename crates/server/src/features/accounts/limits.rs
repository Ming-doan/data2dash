//! Limits for each account. They count by email address, whether or not an account exists.
//!
//! A limit for an account alone would let a stranger lock its owner out. So logins are counted
//! for each account and network. Guesses from many networks only make the limit of each network
//! smaller, and a network that has not tried yet always has some attempts.

use std::{hash::Hash, net::IpAddr, sync::Arc, time::Duration};

use governor::{
    Quota, RateLimiter,
    clock::{Clock, DefaultClock},
};
use sha2::{Digest, Sha256};

use super::capped_store::CappedStore;
use crate::{
    error::ApiError,
    http::{client_ip::ClientIp, rate_limit},
};

type Account = [u8; 32];

const MINUTE: Duration = Duration::from_secs(60);
/// The keys that each limit remembers, a few megabytes of memory.
const MAX_KEYS: usize = 100_000;

struct Limiter<K: Hash + Eq + Clone>(RateLimiter<K, CappedStore<K>, DefaultClock>);

impl<K: Hash + Eq + Clone> Limiter<K> {
    /// Allows `burst` at once, then one more after each `replenish`.
    fn new(burst: u32, replenish: Duration, max_keys: usize) -> Self {
        let burst = burst.try_into().expect("the burst is not zero");
        let quota = Quota::with_period(replenish)
            .expect("the period is not zero")
            .allow_burst(burst);
        let store = CappedStore::new(max_keys);
        Self(RateLimiter::new(quota, store, DefaultClock::default()))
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
    /// Logins of one account from all networks together.
    guesses: Limiter<Account>,
    logins: Limiter<(Account, IpAddr)>,
    logins_under_attack: Limiter<(Account, IpAddr)>,
    registration_emails: Limiter<Account>,
    resend_emails: Limiter<Account>,
    reset_emails: Limiter<Account>,
}

impl Inner {
    fn sweep(&self) {
        self.guesses.sweep();
        self.logins.sweep();
        self.logins_under_attack.sweep();
        self.registration_emails.sweep();
        self.resend_emails.sweep();
        self.reset_emails.sweep();
    }
}

#[derive(Clone)]
pub struct Limits(Arc<Inner>);

impl Limits {
    pub fn new() -> Self {
        Self::with_max_keys(MAX_KEYS)
    }

    fn with_max_keys(max: usize) -> Self {
        // A link from the first emails stays good while more are refused.
        let emails = || Limiter::new(3, 20 * MINUTE, max);
        let inner = Arc::new(Inner {
            guesses: Limiter::new(100, Duration::from_secs(36), max),
            logins: Limiter::new(10, Duration::from_secs(90), max),
            logins_under_attack: Limiter::new(3, 5 * MINUTE, max),
            registration_emails: emails(),
            resend_emails: emails(),
            reset_emails: emails(),
        });
        forget_idle_accounts(&inner);
        Self(inner)
    }

    /// Counts one attempt to prove the password of `email`.
    pub fn login(&self, email: &str, visitor: ClientIp) -> Result<(), ApiError> {
        let account = account(email);
        let limiter = match self.0.guesses.check(&account) {
            Ok(()) => &self.0.logins,
            Err(_) => &self.0.logins_under_attack,
        };
        limiter.check(&(account, visitor.network()))
    }

    /// Counts one email that a registration sends.
    pub fn registration_email(&self, email: &str) -> Result<(), ApiError> {
        self.0.registration_emails.check(&account(email))
    }

    /// Apart from registrations, so that asking again cannot stop one.
    pub fn resend_email(&self, email: &str) -> Result<(), ApiError> {
        self.0.resend_emails.check(&account(email))
    }

    pub fn reset_email(&self, email: &str) -> Result<(), ApiError> {
        self.0.reset_emails.check(&account(email))
    }
}

/// A hash, so that a long address takes no more room than a short one.
fn account(email: &str) -> Account {
    Sha256::digest(email.as_bytes()).into()
}

fn forget_idle_accounts(inner: &Arc<Inner>) {
    let inner = Arc::downgrade(inner);
    tokio::spawn(async move {
        let mut ticks = tokio::time::interval(MINUTE);
        loop {
            ticks.tick().await;
            let Some(inner) = inner.upgrade() else {
                break;
            };
            inner.sweep();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const EMAIL: &str = "ada@example.com";
    const MAX: usize = 100;

    fn network(number: u32) -> ClientIp {
        ClientIp(std::net::Ipv4Addr::from_bits(number).into())
    }

    fn attempts(limits: &Limits, visitor: ClientIp) -> usize {
        (0..20)
            .filter(|_| limits.login(EMAIL, visitor).is_ok())
            .count()
    }

    #[tokio::test]
    async fn one_network_has_ten_attempts_at_one_account() {
        let limits = Limits::new();

        assert_eq!(attempts(&limits, network(1)), 10);
        assert!(limits.login("eve@example.com", network(1)).is_ok());
    }

    #[tokio::test]
    async fn guesses_from_many_networks_never_lock_out_another_one() {
        let limits = Limits::new();

        for stranger in 1..=50 {
            attempts(&limits, network(stranger));
        }

        // Under attack each network gets fewer attempts, but never none.
        assert_eq!(attempts(&limits, network(1000)), 3);
        assert_eq!(attempts(&limits, network(2000)), 3);
    }

    #[tokio::test]
    async fn a_flood_of_addresses_takes_bounded_room_and_locks_nobody_out() {
        let limits = Limits::with_max_keys(MAX);
        assert_eq!(attempts(&limits, network(1)), 10);

        for stranger in 0..50 * MAX as u32 {
            let email = format!("u{stranger}@example.com");
            assert!(limits.login(&email, network(stranger)).is_ok());
            assert!(limits.reset_email(&email).is_ok());
        }

        for keys in [limits.0.logins.0.len(), limits.0.reset_emails.0.len()] {
            assert!(keys <= MAX, "{keys} keys are kept");
        }
        // The owner of a known account still gets in from elsewhere, and can ask for a link.
        assert!(limits.login(EMAIL, network(2)).is_ok());
        assert!(limits.reset_email(EMAIL).is_ok());
        // And the flood did not give the used-up limit back.
        assert!(limits.login(EMAIL, network(1)).is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn idle_accounts_are_forgotten_after_a_minute() {
        let limits = Limits::new();
        let quick = Limiter::<Account>::new(1, Duration::from_millis(1), MAX);
        quick.check(&account(EMAIL)).unwrap();
        limits.login(EMAIL, network(1)).unwrap();

        // The limits count time on the real clock, the minute between sweeps on the paused one.
        std::thread::sleep(Duration::from_millis(20));
        quick.sweep();
        tokio::time::sleep(Duration::from_secs(61)).await;

        assert_eq!(quick.0.len(), 0);
        // A limit that is not free again is kept.
        assert_eq!(limits.0.logins.0.len(), 1);
    }
}
