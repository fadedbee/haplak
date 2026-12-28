//! The types of time a model can hold, and what each says about whose clock it came from.
//!
//! | Type | What it is | Made by |
//! |---|---|---|
//! | [`AgreedTime`] | When this write was agreed: nothing later is written before it | [`AgreedTime::on_commit`] |
//! | [`ClusterTime`] | An instant by the cluster's clocks | [`crate::Database::now`], plus or minus a `Duration` |
//! | [`ExternalTime`] | An instant by someone else's clock (a payment provider's, a file's) | [`ExternalTime::from_unix_ms`] |
//! | [`Date`] | A calendar date, with no time or zone | [`Date::new`], [`ClusterTime::date`] |
//!
//! **`AgreedTime` for when something happened, `ClusterTime` for when something should
//! happen.** An agreed time is known only once its write commits, so it can't be in the
//! future, and the transaction that sets it can't use it to decide anything.
//!
//! ([`crate::LocalTime`], this node's own clock, can't be stored at all.)
//!
//! The instants are stored as milliseconds since 1970, the source being part of the model's
//! recorded shape ([`super::fields::Shape::Time`]), so a field can't change source without a
//! new model version. Times from different sources don't compare:
//!
//! ```compile_fail,E0308
//! use haplak_db::{ClusterTime, ExternalTime};
//! let theirs = ExternalTime::from_unix_ms(1_764_000_000_000);
//! let ours = ClusterTime::from_unix_ms(1_764_000_000_000);
//! assert!(theirs <= ours);
//! ```
//!
//! ```
//! use haplak_db::{ClusterTime, ExternalTime};
//! let theirs = ExternalTime::from_unix_ms(1_764_000_000_000);
//! let ours = ClusterTime::from_unix_ms(1_764_000_000_000);
//! assert!(theirs.as_cluster_time() <= ours); // trusting their clock, and saying so
//! ```
//!
//! ## How an agreed time is filled in
//!
//! A transaction's closure runs on one node, before its time is known, and the log carries a
//! row as its exact bytes. So a row with a *pending* time is written with a placeholder as
//! wide as any real time, beside where it is ([`super::envelope::Stamps`]), and every node
//! replaces it with the slot's time as it applies the write (`pure/stamp.rs`).
//!
//! Pure: no IO, clocks or threads. (Two thread-locals say whether a row is being encoded for
//! the log, or decoded from the database, which serde has no other way to tell a field.)

use super::key::ToKey;
use jiff::civil;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::cmp::Ordering;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::ops::{Add, AddAssign, Sub, SubAssign};
use std::time::Duration;

fn millis(d: Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
}

/// `ms` as RFC 3339, in UTC (or the number, past the year 9999).
fn write_ms(ms: u64, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    match i64::try_from(ms).ok().and_then(|ms| jiff::Timestamp::from_millisecond(ms).ok()) {
        Some(t) => write!(f, "{t}"),
        None => write!(f, "{ms} ms after 1970"),
    }
}

/// An instant, for haplak-view (`haplak::view::Timestamp`): the last one it can hold, if `ms`
/// is past it.
fn timestamp(ms: u64) -> jiff::Timestamp {
    i64::try_from(ms).ok().and_then(|ms| jiff::Timestamp::from_millisecond(ms).ok()).unwrap_or(jiff::Timestamp::MAX)
}

/// What [`ClusterTime`] and [`ExternalTime`] share: milliseconds since 1970, stored as the
/// number.
macro_rules! instant {
    ($t:ident) => {
        impl $t {
            /// The instant `ms` milliseconds after 1970 began, in UTC.
            pub const fn from_unix_ms(ms: u64) -> $t {
                $t(ms)
            }

            /// Milliseconds since 1970 began, in UTC.
            pub const fn unix_ms(self) -> u64 {
                self.0
            }

            /// Whole seconds since 1970 began, in UTC.
            pub const fn unix_secs(self) -> u64 {
                self.0 / 1000
            }

            /// How long after `earlier` this is: zero if it is before it.
            pub fn since(self, earlier: $t) -> Duration {
                Duration::from_millis(self.0.saturating_sub(earlier.0))
            }
        }

        impl Add<Duration> for $t {
            type Output = $t;
            fn add(self, d: Duration) -> $t {
                $t(self.0.saturating_add(millis(d)))
            }
        }

        impl AddAssign<Duration> for $t {
            fn add_assign(&mut self, d: Duration) {
                *self = *self + d;
            }
        }

        impl Sub<Duration> for $t {
            type Output = $t;
            fn sub(self, d: Duration) -> $t {
                $t(self.0.saturating_sub(millis(d)))
            }
        }

        impl SubAssign<Duration> for $t {
            fn sub_assign(&mut self, d: Duration) {
                *self = *self - d;
            }
        }

        impl fmt::Display for $t {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write_ms(self.0, f)
            }
        }

        impl fmt::Debug for $t {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}({self})", stringify!($t))
            }
        }

        impl ToKey for $t {
            fn write_key(&self, out: &mut Vec<u8>) {
                self.0.write_key(out);
            }
        }

        impl From<$t> for jiff::Timestamp {
            fn from(t: $t) -> jiff::Timestamp {
                timestamp(t.0)
            }
        }

        impl From<$t> for haplak_message::Arg {
            fn from(t: $t) -> haplak_message::Arg {
                timestamp(t.0).into()
            }
        }
    };
}

/// An instant by the cluster's clocks: what [`crate::Database::now`] gives, or that plus or
/// minus a `Duration`. For when something should happen: a deadline, an expiry, a lockout's
/// end. (For when something happened, see [`AgreedTime`].)
///
/// ```
/// use haplak_db::ClusterTime;
/// use std::time::Duration;
/// let now = ClusterTime::from_unix_ms(1_764_000_000_000); // in an app, db.now()
/// let due = now + Duration::from_secs(30 * 60);
/// assert!(due > now);
/// assert_eq!(due.since(now), Duration::from_secs(1800));
/// assert_eq!(now.since(due), Duration::ZERO);
/// ```
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ClusterTime(u64);
instant!(ClusterTime);

impl ClusterTime {
    /// The date it is, in UTC.
    pub fn date(self) -> Date {
        Date(jiff::Timestamp::from(self).to_zoned(jiff::tz::TimeZone::UTC).date())
    }
}

/// An instant by someone else's clock: a payment provider's, or one in a file. It is stored
/// as it came, and compared with the cluster's times only by trusting that clock
/// ([`ExternalTime::as_cluster_time`]).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ExternalTime(u64);
instant!(ExternalTime);

impl ExternalTime {
    /// The same instant, trusting the clock it came from to agree with the cluster's.
    pub const fn as_cluster_time(self) -> ClusterTime {
        ClusterTime(self.0)
    }
}

/// What a pending time is written as: 13 digits, as every time from 2001 to 2286 is, and
/// later than all of them, so it sorts after every known time.
pub(crate) const PENDING_MS: u64 = 9_999_999_999_999;
/// And when the row is encoded a second time, to find the places: only the last digit (and,
/// as eight big-endian bytes, the last byte) differs.
pub(crate) const PENDING_AGAIN_MS: u64 = PENDING_MS - 1;

/// Where an [`AgreedTime`] came from, which decides whether a row may hold it.
#[derive(Clone, Copy, Debug)]
enum Origin {
    /// [`AgreedTime::on_commit`]: not known yet.
    Pending,
    /// Read from the database, or made for a test.
    Agreed,
    /// Parsed from something else: the database never agreed to it.
    Claimed,
}

/// When a write was agreed by the cluster: nothing later is written before it. Setting a field
/// to [`AgreedTime::on_commit`] fills it in with the time its transaction commits, the same
/// on every node:
///
/// ```ignore
/// #[haplak::model(table_id = 2, version = 1)]
/// struct Order {
///     #[primary_key(serial)]
///     id: u64,
///     #[index]
///     placed_at: AgreedTime,
/// }
/// db.write(|tx| tx.insert_serial(|id| Order { id, placed_at: AgreedTime::on_commit() }))?;
/// ```
///
/// - **It is for when something happened.** It isn't known until the transaction commits: in
///   the transaction that sets it, [`AgreedTime::time`] is `None`. Read afterwards, it is
///   always `Some`. ([`crate::Committed::time`] has it too.)
/// - **It follows the log.** No later write has an earlier one, whichever nodes took them.
///   Writes agreed together have an equal one, so sort by it and then by id.
/// - **An update keeps it,** unless it sets it to `on_commit()` again.
/// - **It may have a plain `#[index]`,** whose keys are [`ClusterTime`]s (`tx.range_by(
///   OrderIndex::placed_at, yesterday..)`), but not be a unique index or a primary key, since
///   two writes may have the same one.
/// - **Only real ones are stored.** One parsed from JSON, say, is refused when its row is
///   written. (Tests can make one: `haplak::testing::agreed_time`.)
#[derive(Clone, Copy)]
pub struct AgreedTime {
    ms: u64,
    origin: Origin,
}

impl AgreedTime {
    /// The time the transaction writing it commits, filled in when it does.
    pub const fn on_commit() -> AgreedTime {
        AgreedTime { ms: PENDING_MS, origin: Origin::Pending }
    }

    /// When it was: `None` until its transaction has committed.
    pub const fn time(self) -> Option<ClusterTime> {
        match self.origin {
            Origin::Pending => None,
            Origin::Agreed | Origin::Claimed => Some(ClusterTime(self.ms)),
        }
    }

    /// A slot's time, from the log.
    pub(crate) const fn agreed(ms: u64) -> AgreedTime {
        AgreedTime { ms, origin: Origin::Agreed }
    }
}

/// For tests: a time as if the cluster had agreed it.
#[cfg(any(test, feature = "testing"))]
pub fn agreed_time(ms: u64) -> AgreedTime {
    AgreedTime::agreed(ms)
}

impl PartialEq for AgreedTime {
    fn eq(&self, other: &AgreedTime) -> bool {
        self.ms == other.ms
    }
}
impl Eq for AgreedTime {}
impl PartialOrd for AgreedTime {
    fn partial_cmp(&self, other: &AgreedTime) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
/// In the order they were agreed, a pending one last.
impl Ord for AgreedTime {
    fn cmp(&self, other: &AgreedTime) -> Ordering {
        self.ms.cmp(&other.ms)
    }
}
impl Hash for AgreedTime {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.ms.hash(state);
    }
}

impl fmt::Display for AgreedTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.time() {
            Some(t) => t.fmt(f),
            None => f.write_str("not agreed yet"),
        }
    }
}

impl fmt::Debug for AgreedTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "AgreedTime({self})")
    }
}

/// What a row being encoded held.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Held {
    /// Pending times, each written as the placeholder.
    pub pending: usize,
    /// Times the database never agreed to.
    pub claimed: usize,
}

#[expect(
    clippy::disallowed_types,
    reason = "serde has no other way to tell a field that its row is being encoded or decoded, and each is put back afterwards"
)]
mod row {
    use super::Held;
    use std::cell::Cell;

    thread_local! {
        /// While a row is encoded for the log: the placeholder, and what it has held so far.
        pub(super) static WRITING: Cell<Option<(u64, Held)>> = const { Cell::new(None) };
        /// While a row is decoded from the database: the latest agreed time in it so far.
        pub(super) static READING: Cell<Option<u64>> = const { Cell::new(None) };
    }

    /// Puts a thread-local back as it was, even if a `Serialize` panics.
    struct Restore<T: Copy + 'static>(&'static std::thread::LocalKey<Cell<Option<T>>>, Option<T>);

    impl<T: Copy> Drop for Restore<T> {
        fn drop(&mut self) {
            self.0.with(|c| c.set(self.1));
        }
    }

/// Runs `f`, which encodes a row (or its keys) for the log, writing pending times as
/// `pending_as`; and says what it held.
pub(crate) fn writing<R>(pending_as: u64, f: impl FnOnce() -> R) -> (R, Held) {
    let _before = Restore(&WRITING, WRITING.with(|w| w.replace(Some((pending_as, Held::default())))));
    let out = f();
    let held = WRITING.with(Cell::get).map_or(Held::default(), |(_, h)| h);
    (out, held)
}

    /// Runs `f`, which decodes a row from the database (or a backup of one), whose agreed times
    /// are therefore real; and gives the latest of them (0: none).
    pub(crate) fn reading<R>(f: impl FnOnce() -> R) -> (R, u64) {
        let _before = Restore(&READING, READING.with(|r| r.replace(Some(0))));
        let out = f();
        (out, READING.with(Cell::get).unwrap_or(0))
    }
}

use row::{READING, WRITING};
pub(crate) use row::{reading, writing};

impl AgreedTime {
    /// The number to write now, noting it if a row is being encoded. `None`: pending, and
    /// nothing is there to fill it in.
    fn written_ms(&self) -> Option<u64> {
        WRITING.with(|w| match (w.get(), self.origin) {
            (Some((pending_as, mut held)), Origin::Pending) => {
                held.pending += 1;
                w.set(Some((pending_as, held)));
                Some(pending_as)
            }
            (Some((pending_as, mut held)), Origin::Claimed) => {
                held.claimed += 1;
                w.set(Some((pending_as, held)));
                Some(self.ms)
            }
            (None, Origin::Pending) => None,
            _ => Some(self.ms),
        })
    }
}

/// Milliseconds since 1970, as [`ClusterTime`]; in a binary encoding, always eight bytes
/// (big-endian), so that a placeholder is as wide as what replaces it. Outside a row, a pending
/// one is `null`.
impl Serialize for AgreedTime {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let ms = self.written_ms();
        if s.is_human_readable() {
            match ms {
                Some(ms) => s.serialize_u64(ms),
                None => s.serialize_none(),
            }
        } else {
            ms.unwrap_or(PENDING_MS).to_be_bytes().serialize(s)
        }
    }
}

impl<'de> Deserialize<'de> for AgreedTime {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<AgreedTime, D::Error> {
        let ms = if d.is_human_readable() { u64::deserialize(d)? } else { u64::from_be_bytes(<[u8; 8]>::deserialize(d)?) };
        Ok(READING.with(|r| match r.get() {
            // Only a row this transaction has just written holds the placeholder.
            Some(_) if ms == PENDING_MS => AgreedTime::on_commit(),
            Some(latest) => {
                r.set(Some(latest.max(ms)));
                AgreedTime::agreed(ms)
            }
            None => AgreedTime { ms, origin: Origin::Claimed },
        }))
    }
}

/// As a [`ClusterTime`]'s (and a `u64`'s).
impl ToKey for AgreedTime {
    fn write_key(&self, out: &mut Vec<u8>) {
        self.written_ms().unwrap_or(PENDING_MS).write_key(out);
    }
}

/// In a message or a page: the time, or nothing while it is pending.
impl From<AgreedTime> for haplak_message::Arg {
    fn from(t: AgreedTime) -> haplak_message::Arg {
        t.time().map_or_else(|| "".into(), Into::into)
    }
}

impl From<AgreedTime> for Option<ClusterTime> {
    fn from(t: AgreedTime) -> Option<ClusterTime> {
        t.time()
    }
}

/// A calendar date, with no time or zone: a birthday, or the day a report is about. Stored,
/// and shown, as `2026-12-24`.
///
/// ```
/// use haplak_db::{ClusterTime, Date};
/// let date: Date = "2026-12-24".parse().unwrap();
/// assert_eq!(Some(date), Date::new(2026, 12, 24));
/// assert_eq!(date.next().to_string(), "2026-12-25");
/// assert_eq!(date.at_hour(7).to_string(), "2026-12-24T07:00:00Z"); // UTC
/// assert_eq!(date.at_hour(7).date(), date);
/// ```
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Date(civil::Date);

impl Date {
    /// `None` if there is no such date (or it is before year 0).
    pub fn new(year: u16, month: u8, day: u8) -> Option<Date> {
        let part = |n: u8| i8::try_from(n).ok();
        civil::Date::new(i16::try_from(year).ok()?, part(month)?, part(day)?).ok().map(Date)
    }

    pub fn year(self) -> u16 {
        self.0.year() as u16
    }

    /// 1 to 12.
    pub fn month(self) -> u8 {
        self.0.month() as u8
    }

    /// 1 to 31.
    pub fn day(self) -> u8 {
        self.0.day() as u8
    }

    /// The day after (the last day of the year 9999 has none, and is its own).
    pub fn next(self) -> Date {
        Date(self.0.tomorrow().unwrap_or(self.0))
    }

    /// The instant it is `hour` o'clock on this date, in UTC (`hour` from 0 to 23; more is
    /// taken as 23). Dates before 1970 give 1970.
    pub fn at_hour(self, hour: u8) -> ClusterTime {
        let at = self.0.at(hour.min(23) as i8, 0, 0, 0).to_zoned(jiff::tz::TimeZone::UTC);
        ClusterTime(at.map_or(0, |z| u64::try_from(z.timestamp().as_millisecond()).unwrap_or(0)))
    }
}

/// What a string that isn't a [`Date`] was.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotADate(pub String);

impl fmt::Display for NotADate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?} isn't a date, as 2026-12-24 is", self.0)
    }
}
impl std::error::Error for NotADate {}

/// Exactly `YYYY-MM-DD`.
impl std::str::FromStr for Date {
    type Err = NotADate;
    fn from_str(s: &str) -> Result<Date, NotADate> {
        let digits = |r: std::ops::Range<usize>| s.get(r).filter(|p| p.bytes().all(|b| b.is_ascii_digit())).and_then(|p| p.parse::<u16>().ok());
        let separated = s.len() == 10 && s.as_bytes()[4] == b'-' && s.as_bytes()[7] == b'-';
        let date = (|| Date::new(digits(0..4)?, digits(5..7)? as u8, digits(8..10)? as u8))();
        date.filter(|_| separated).ok_or_else(|| NotADate(s.to_string()))
    }
}

impl fmt::Display for Date {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:04}-{:02}-{:02}", self.year(), self.month(), self.day())
    }
}

impl fmt::Debug for Date {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Date({self})")
    }
}

impl Serialize for Date {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Date {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Date, D::Error> {
        String::deserialize(d)?.parse().map_err(serde::de::Error::custom)
    }
}

/// Year, month and day, so that keys are in order.
impl ToKey for Date {
    fn write_key(&self, out: &mut Vec<u8>) {
        self.year().write_key(out);
        self.month().write_key(out);
        self.day().write_key(out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: u64 = 1_764_000_000_000;

    #[test]
    fn a_cluster_time_is_stored_and_ordered_as_its_number() {
        let t = ClusterTime::from_unix_ms(T);
        assert_eq!(serde_json::to_string(&t).unwrap(), "1764000000000");
        assert_eq!(serde_json::from_str::<ClusterTime>("1764000000000").unwrap(), t);
        assert_eq!(postcard::to_allocvec(&t).unwrap(), postcard::to_allocvec(&T).unwrap());
        assert_eq!(t.to_key(), T.to_key());
        assert_eq!(ExternalTime::from_unix_ms(T).to_key(), T.to_key());
        assert_eq!(AgreedTime::agreed(T).to_key(), T.to_key());
        assert_eq!(t.to_string(), "2025-11-24T16:00:00Z");
        assert_eq!(ClusterTime::from_unix_ms(u64::MAX).to_string(), format!("{} ms after 1970", u64::MAX));
        assert_eq!(jiff::Timestamp::from(t).as_millisecond(), T as i64);
    }

    #[test]
    fn arithmetic_never_wraps() {
        let t = ClusterTime::from_unix_ms(5);
        assert_eq!((t - Duration::from_secs(1)).unix_ms(), 0);
        assert_eq!((ClusterTime::from_unix_ms(u64::MAX) + Duration::from_secs(1)).unix_ms(), u64::MAX);
        assert_eq!(t.since(t + Duration::from_secs(1)), Duration::ZERO);
        assert_eq!((t + Duration::from_secs(1)).since(t), Duration::from_secs(1));
    }

    #[test]
    fn where_an_agreed_time_came_from_is_known() {
        let json = T.to_string();
        let claimed: AgreedTime = serde_json::from_str(&json).unwrap();
        let (real, latest) = reading(|| serde_json::from_str::<AgreedTime>(&json).unwrap());
        assert_eq!((claimed, latest), (real, T), "equal, whatever their origins");
        assert_eq!(real.time(), Some(ClusterTime::from_unix_ms(T)));
        let held = |t: AgreedTime| writing(PENDING_MS, || serde_json::to_string(&t).unwrap());
        assert_eq!(held(real), (json.clone(), Held::default()));
        assert_eq!(held(claimed), (json, Held { pending: 0, claimed: 1 }));
        assert_eq!(held(AgreedTime::on_commit()), (PENDING_MS.to_string(), Held { pending: 1, claimed: 0 }));
    }

    #[test]
    fn a_pending_time_is_unknown_and_last() {
        let pending = AgreedTime::on_commit();
        assert_eq!((pending.time(), pending.to_string().as_str()), (None, "not agreed yet"));
        assert!(pending > AgreedTime::agreed(T));
        assert_eq!(serde_json::to_string(&pending).unwrap(), "null", "outside a row");
        // A row this transaction wrote, read back in it.
        let (again, _) = reading(|| serde_json::from_str::<AgreedTime>(&PENDING_MS.to_string()).unwrap());
        assert_eq!(again.time(), None);
        // The same width whatever it holds, in either encoding.
        assert_eq!(PENDING_MS.to_string().len(), T.to_string().len());
        assert_eq!(postcard::to_allocvec(&pending).unwrap().len(), 8);
        assert_eq!(postcard::to_allocvec(&AgreedTime::agreed(1)).unwrap(), 1u64.to_be_bytes());
    }

    #[test]
    fn dates_parse_strictly_and_sort() {
        let d = |s: &str| s.parse::<Date>();
        for bad in ["2026-2-03", "2026-02-30", "20260203", "2026-02-03T00:00", "+026-02-03", "2026/02/03", "", "éé-02-03x"] {
            assert!(d(bad).is_err(), "{bad}");
        }
        let (a, b) = (d("2026-12-31").unwrap(), d("2027-01-01").unwrap());
        assert!(a < b && a.to_key() < b.to_key());
        assert_eq!(a.next(), b);
        assert_eq!(serde_json::to_string(&a).unwrap(), "\"2026-12-31\"");
        assert_eq!(serde_json::from_str::<Date>("\"2026-12-31\"").unwrap(), a);
        assert_eq!((b.year(), b.month(), b.day()), (2027, 1, 1));
        assert_eq!(a.at_hour(99), a.at_hour(23));
        assert_eq!(Date::new(1960, 1, 1).unwrap().at_hour(0).unix_ms(), 0);
    }
}
