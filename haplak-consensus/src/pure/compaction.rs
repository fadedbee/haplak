//! Where to put a new base: how much log to keep below the point the
//! application says its state covers.
//!
//! The application calls `compact_log(upto)` once its state after every slot
//! below `upto` is durable and agreed.  Dropping the log right up to `upto`
//! would send any peer even slightly behind to fetch a snapshot, so a tail
//! is kept: at least [`Keep::slots`] slots and [`Keep::ms`] of effective time
//! below `upto`, whichever keeps more, but never more than [`Keep::bytes`] of
//! log on disk (a bulk load can make a few minutes of log very large), and
//! never slots older than [`Keep::max_ms`] before now, so that a value an
//! application has deleted leaves the log within a known time.

use super::types::Slot;

/// How much log to keep below the point the application covers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Keep {
    pub slots: u64,
    pub ms: u64,
    pub bytes: u64,
    /// No slot whose effective time is this long before now is kept.
    pub max_ms: u64,
}

/// The new base, if it is above `first` (the current one): `upto` less the
/// tail [`Keep`] asks for.  `time_of` gives each held slot's effective time,
/// `segments` the log's files on disk, as (first slot, bytes), in order, and
/// `now` the time, in ms (as effective times are).
pub fn choose_base(first: Slot, upto: Slot, keep: &Keep, time_of: impl Fn(Slot) -> Option<u64>, segments: &[(Slot, u64)], now: u64) -> Option<Slot> {
    if upto <= first {
        return None;
    }
    let by_slots = upto.saturating_sub(keep.slots).max(first);
    // The first slot (below `upto`) whose time is after `since` (times never go back).
    let first_after = |since: u64| {
        let (mut lo, mut hi) = (first, upto);
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if time_of(mid).is_some_and(|t| t > since) {
                hi = mid;
            } else {
                lo = mid + 1;
            }
        }
        lo
    };
    // Within `keep.ms` of the last one covered; and never older than `keep.max_ms`.
    let end = time_of(upto - 1)?;
    let within = |since: Option<u64>| since.map_or(first, &first_after);
    let wanted = by_slots.min(within(end.checked_sub(keep.ms)));
    let wanted = wanted.max(within(now.checked_sub(keep.max_ms)));
    // Within the byte limit: the first segment from which the rest fits.
    let (mut fits, mut total) = (None, 0u64);
    for &(start, bytes) in segments.iter().rev() {
        total = total.saturating_add(bytes);
        if total > keep.bytes {
            break;
        }
        fits = Some(start);
    }
    let from_bytes = match fits {
        Some(start) => start,
        // Even the last segment alone is over: keep from its start at most.
        None if total > keep.bytes => segments.last().map_or(first, |s| s.0),
        None => first,
    };
    let base = wanted.max(from_bytes).min(upto);
    (base > first).then_some(base)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOTS: u64 = u64::MAX;

    #[test]
    fn keeps_the_larger_of_slots_and_time_within_bytes() {
        // Slot s at s * 10 ms.
        let time = |s: Slot| (s < 1000).then_some(s * 10);
        let one = [(0, 100)];
        // Nothing to drop.
        assert_eq!(choose_base(500, 500, &Keep { max_ms: LOTS, slots: 0, ms: 0, bytes: LOTS }, time, &one, 0), None);
        assert_eq!(choose_base(500, 600, &Keep { max_ms: LOTS, slots: 200, ms: 0, bytes: LOTS }, time, &one, 0), None, "the tail reaches below the base");
        // Slots alone, time alone, and the larger of the two.
        assert_eq!(choose_base(0, 1000, &Keep { max_ms: LOTS, slots: 100, ms: 0, bytes: LOTS }, time, &one, 0), Some(900));
        assert_eq!(choose_base(0, 1000, &Keep { max_ms: LOTS, slots: 0, ms: 2_000, bytes: LOTS }, time, &one, 0), Some(800), "slots 800..999 are within 2 s of 9 990 ms");
        assert_eq!(choose_base(0, 1000, &Keep { max_ms: LOTS, slots: 300, ms: 2_000, bytes: LOTS }, time, &one, 0), Some(700));
        assert_eq!(choose_base(0, 1000, &Keep { max_ms: LOTS, slots: 0, ms: 0, bytes: LOTS }, time, &one, 0), Some(1000), "no tail at all");
        // Too many bytes: the tail shrinks to whole segments that fit.
        let segs = [(0, 400), (400, 400), (800, 400)];
        assert_eq!(choose_base(0, 1000, &Keep { max_ms: LOTS, slots: 900, ms: 0, bytes: 850 }, time, &segs, 0), Some(400));
        assert_eq!(choose_base(0, 1000, &Keep { max_ms: LOTS, slots: 900, ms: 0, bytes: 300 }, time, &segs, 0), Some(800), "the last segment alone is over");
        assert_eq!(choose_base(0, 1000, &Keep { max_ms: LOTS, slots: 100, ms: 0, bytes: 300 }, time, &segs, 0), Some(900), "the slot rule keeps less anyway");
    }

    #[test]
    fn never_keeps_slots_older_than_the_limit() {
        // Slot s at s * 10 ms; a generous tail by slots and time.
        let time = |s: Slot| (s < 1000).then_some(s * 10);
        let one = [(0, 100)];
        let keep = Keep { slots: 900, ms: 9_000, bytes: LOTS, max_ms: 3_000 };
        // At 9 990 ms, nothing before 6 990 ms stays: slots 700 and on.
        assert_eq!(choose_base(0, 1000, &keep, time, &one, 9_990), Some(700));
        // Much later (an idle app), everything below `upto` goes.
        assert_eq!(choose_base(0, 1000, &keep, time, &one, 1_000_000), Some(1000));
        // Early on, the limit keeps everything the other rules keep.
        assert_eq!(choose_base(0, 1000, &keep, time, &one, 2_000), Some(100));
    }
}
