//! The cluster-wide sign-up budget: how many people may register themselves (or through an
//! invitation) across the whole cluster, as a burst and then a steady rate, so a determined
//! visitor cannot fill the log with accounts by spreading them over the nodes (each node's
//! rate limits see only its own share).
//!
//! The generic cell rate algorithm, as haplak-view's rate limits use, kept as one time (when the
//! budget spent so far is paid off). The time is stored in the database (`AuthSettings`),
//! charged inside the registering transaction, so every node agrees on it, and charged by
//! the cluster's clock (`db.now()`), so one node whose own is wrong neither uses the budget up
//! nor fills it.
//!
//! Pure: times are passed in.

use haplak_db::ClusterTime;
use std::time::Duration;

const DAY: Duration = Duration::from_secs(86_400);

/// A burst, then a steady rate a day: `Budget::new(25, 100)` allows 25 at once, then one
/// every 14.4 minutes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Budget {
    pub burst: u64,
    pub per_day: u64,
}

impl Budget {
    pub const fn new(burst: u64, per_day: u64) -> Budget {
        Budget { burst, per_day }
    }

    /// The time one unit uses up (in whole ms, rounded up).
    fn span(&self) -> Duration {
        Duration::from_millis((DAY.as_millis() as u64).div_ceil(self.per_day.max(1)))
    }

    /// Charges one unit at `now`, against a budget paid off at `until`: `Ok` with the new
    /// `until`, or `Err` with when it would fit.
    pub fn charge(&self, until: ClusterTime, now: ClusterTime) -> Result<ClusterTime, ClusterTime> {
        let span = self.span();
        let after = until.max(now) + span;
        let room = span.saturating_mul(u32::try_from(self.burst.max(1)).unwrap_or(u32::MAX));
        if after > now + room { Err(after - room) } else { Ok(after) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_burst_then_a_steady_rate() {
        let b = Budget::new(2, 24); // a burst of 2, then one an hour
        let start = ClusterTime::from_unix_ms(1_764_000_000_000);
        let hours = |n: u64| start + Duration::from_secs(3600 * n);
        let hour = hours(1);
        let u = b.charge(ClusterTime::from_unix_ms(0), start).unwrap();
        let u = b.charge(u, start).unwrap();
        assert_eq!(b.charge(u, start), Err(hour), "the third fits in an hour");
        assert_eq!(b.charge(u, hour - Duration::from_millis(1)), Err(hour));
        let u = b.charge(u, hour).unwrap();
        assert!(b.charge(u, hour).is_err());
        // A long quiet spell refills the burst, and no more.
        let u = b.charge(u, hours(100)).unwrap();
        let u = b.charge(u, hours(100)).unwrap();
        assert!(b.charge(u, hours(100)).is_err());
    }
}
