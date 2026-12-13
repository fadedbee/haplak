//! The cluster-wide sign-up budget: how many people may register themselves (or through an
//! invitation) across the whole cluster, as a burst and then a steady rate, so a determined
//! visitor cannot fill the log with accounts by spreading them over the nodes (each node's
//! rate limits see only its own share).
//!
//! The generic cell rate algorithm, as haplak-view's rate limits use, kept as one time (when the
//! budget spent so far is paid off). The time is stored in the database (`AuthSettings`),
//! charged inside the registering transaction, so every node agrees on it; the clock it is
//! charged by is the registering node's, as data, like `registered_at_ms`.
//!
//! Pure: times are passed in.

/// A day, in ms.
pub const DAY_MS: u64 = 86_400_000;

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

    /// The ms one unit uses up (rounded up).
    fn span(&self) -> u64 {
        DAY_MS.div_ceil(self.per_day.max(1))
    }

    /// Charges one unit at `now_ms`, against a budget paid off at `until_ms`: `Ok` with the
    /// new `until_ms`, or `Err` with when it would fit.
    pub fn charge(&self, until_ms: u64, now_ms: u64) -> Result<u64, u64> {
        let span = self.span();
        let after = until_ms.max(now_ms) + span;
        let room = span.saturating_mul(self.burst.max(1));
        if after > now_ms.saturating_add(room) { Err(after - room) } else { Ok(after) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_burst_then_a_steady_rate() {
        let b = Budget::new(2, 24); // a burst of 2, then one an hour
        let hour = 3_600_000;
        let u = b.charge(0, 0).unwrap();
        let u = b.charge(u, 0).unwrap();
        assert_eq!(b.charge(u, 0), Err(hour), "the third fits in an hour");
        assert_eq!(b.charge(u, hour - 1), Err(hour));
        let u = b.charge(u, hour).unwrap();
        assert!(b.charge(u, hour).is_err());
        // A long quiet spell refills the burst, and no more.
        let u = b.charge(u, 100 * hour).unwrap();
        let u = b.charge(u, 100 * hour).unwrap();
        assert!(b.charge(u, 100 * hour).is_err());
    }
}
