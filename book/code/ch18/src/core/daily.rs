//! Daily work: when it's due.

// ANCHOR: due
/// The hour of the day (UTC) daily work runs from.
pub const DAILY_HOUR: u64 = 7;

const DAY_MS: u64 = 24 * 60 * 60 * 1000;

/// The day (since 1970, UTC) daily work is due for at `now_ms`, if it's
/// past the hour; `None` before it.
pub fn due_day(now_ms: u64) -> Option<u64> {
    let (day, into) = (now_ms / DAY_MS, now_ms % DAY_MS);
    (into >= DAILY_HOUR * 60 * 60 * 1000).then_some(day)
}
// ANCHOR_END: due

/// A moment on day `day`, at `hour` and `minute` (UTC), in ms: for tests.
pub fn at(day: u64, hour: u64, minute: u64) -> u64 {
    day * DAY_MS + (hour * 60 + minute) * 60 * 1000
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn daily_work_is_due_from_seven() {
        assert_eq!(due_day(at(20_000, 6, 59)), None);
        assert_eq!(due_day(at(20_000, 7, 0)), Some(20_000));
        assert_eq!(due_day(at(20_000, 23, 59)), Some(20_000));
    }
}
