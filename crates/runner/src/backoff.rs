use std::time::Duration;

const FIRST: Duration = Duration::from_secs(1);
const LONGEST: Duration = Duration::from_secs(30);

/// How long to wait before the next try. The random part keeps many runners from coming back at
/// the same moment after the server restarts.
pub struct Backoff {
    limit: Duration,
}

impl Backoff {
    pub fn new() -> Self {
        Self { limit: FIRST }
    }

    /// Between half of the limit and the limit, which doubles each time up to 30 seconds.
    pub fn next(&mut self) -> Duration {
        let delay = self.limit.mul_f64(0.5 + fastrand::f64() / 2.0);
        self.limit = (self.limit * 2).min(LONGEST);
        delay
    }

    /// A refused runner is not accepted a moment later, so it asks as rarely as possible.
    pub fn slow_down(&mut self) {
        self.limit = LONGEST;
    }

    /// Starts again after a connection that lasted. One that ends at once does not count, so that
    /// two runners with the same identity do not push each other out every second.
    pub fn connected_for(&mut self, duration: Duration) {
        if duration >= LONGEST {
            *self = Self::new();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_delay_grows_to_30_seconds() {
        let mut backoff = Backoff::new();

        for limit in [1, 2, 4, 8, 16, 30, 30, 30] {
            let limit = Duration::from_secs(limit);
            let delay = backoff.next();
            assert!(
                limit / 2 <= delay && delay <= limit,
                "{delay:?} of {limit:?}"
            );
        }
    }

    #[test]
    fn only_a_lasting_connection_starts_again() {
        let mut backoff = Backoff::new();
        backoff.slow_down();

        backoff.connected_for(Duration::from_secs(29));
        assert!(backoff.next() >= LONGEST / 2);

        backoff.connected_for(LONGEST);
        assert!(backoff.next() <= FIRST);
    }
}
