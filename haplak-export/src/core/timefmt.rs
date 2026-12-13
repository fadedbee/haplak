//! Times: reading each representation a model may use ([`TimeRepr`]) into a UTC instant, and
//! writing one as SQL wants it, with no date library.
//!
//! Pure: no IO, clocks or threads.

use haplak_db::TimeRepr;
use serde_json::Value as J;

/// A UTC instant: seconds since the Unix epoch, and nanoseconds within the second.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Instant {
    pub secs: i64,
    pub nanos: u32,
}

/// Days since 1970-01-01 of a civil date (Howard Hinnant's algorithm).
pub fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The civil date of a day count since 1970-01-01.
pub fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn is_leap(y: i64) -> bool {
    (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
}

/// `YYYY-MM-DD HH:MM:SS.ffffff` (microseconds, as both databases store them), in UTC.
pub fn format_utc(t: Instant) -> String {
    let days = t.secs.div_euclid(86_400);
    let rem = t.secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}.{:06}", rem / 3600, rem / 60 % 60, rem % 60, t.nanos / 1000)
}

/// RFC 3339 (`2026-12-05T10:00:00.123Z`), for JSON exports.
pub fn format_rfc3339(t: Instant) -> String {
    let s = format_utc(t).replacen(' ', "T", 1);
    format!("{s}Z")
}

#[allow(clippy::too_many_arguments)]
fn from_parts(y: i64, mo: u32, d: u32, h: u32, mi: u32, s: u32, nanos: u32, offset_secs: i64) -> Result<Instant, String> {
    let ok = (1..=12).contains(&mo) && (1..=31).contains(&d) && h < 24 && mi < 60 && s < 61 && nanos < 1_000_000_000;
    if !ok {
        return Err(format!("not a date and time: {y}-{mo}-{d} {h}:{mi}:{s}"));
    }
    let secs = days_from_civil(y, mo, d) * 86_400 + (h * 3600 + mi * 60 + s) as i64 - offset_secs;
    Ok(Instant { secs, nanos })
}

fn num(s: &str) -> Result<u32, String> {
    s.parse().map_err(|_| format!("not a number: {s:?}"))
}

/// Fractional seconds (`.123`) as nanoseconds.
fn frac(s: &str) -> Result<u32, String> {
    if s.is_empty() {
        return Ok(0);
    }
    let digits: String = s.chars().take(9).collect();
    if !digits.chars().all(|c| c.is_ascii_digit()) {
        return Err(format!("not a fraction: {s:?}"));
    }
    Ok(num(&digits)? * 10u32.pow(9 - digits.len() as u32))
}

/// `YYYY-MM-DD`, `HH:MM:SS[.f]` and an offset in seconds.
fn parse_date_time(date: &str, time: &str, offset_secs: i64) -> Result<Instant, String> {
    let mut dp = date.splitn(3, '-');
    let (y, mo, d) = (dp.next().unwrap_or(""), dp.next().unwrap_or(""), dp.next().unwrap_or(""));
    let y: i64 = y.parse().map_err(|_| format!("not a year: {y:?}"))?;
    let (hms, f) = time.split_once('.').unwrap_or((time, ""));
    let mut tp = hms.splitn(3, ':');
    let (h, mi, s) = (tp.next().unwrap_or(""), tp.next().unwrap_or(""), tp.next().unwrap_or("0"));
    from_parts(y, num(mo)?, num(d)?, num(h)?, num(mi)?, num(s)?, frac(f)?, offset_secs)
}

/// `+HH:MM`, `-HH:MM[:SS]` or `Z`, in seconds.
fn parse_offset(s: &str) -> Result<i64, String> {
    if s == "Z" || s == "z" {
        return Ok(0);
    }
    let (sign, rest) = match s.as_bytes().first() {
        Some(b'+') => (1, &s[1..]),
        Some(b'-') => (-1, &s[1..]),
        _ => return Err(format!("not an offset: {s:?}")),
    };
    let mut p = rest.split(':');
    let h = num(p.next().unwrap_or("0"))? as i64;
    let m = num(p.next().unwrap_or("0"))? as i64;
    let sec = num(p.next().unwrap_or("0"))? as i64;
    Ok(sign * (h * 3600 + m * 60 + sec))
}

/// RFC 3339: `2026-12-05T10:00:00.5+01:00`.
pub fn parse_rfc3339(s: &str) -> Result<Instant, String> {
    let (date, rest) = s.split_once(['T', 't', ' ']).ok_or_else(|| format!("not RFC 3339: {s:?}"))?;
    let split = rest.find(['Z', 'z', '+', '-']).ok_or_else(|| format!("no offset: {s:?}"))?;
    parse_date_time(date, &rest[..split], parse_offset(&rest[split..])?)
}

/// ISO 8601 without an offset (`2026-12-05T10:00:00.5`), taken as UTC.
pub fn parse_naive(s: &str) -> Result<Instant, String> {
    let (date, time) = s.split_once(['T', 't', ' ']).ok_or_else(|| format!("not a date and time: {s:?}"))?;
    parse_date_time(date, time, 0)
}

/// The day of the year (1-based) to month and day.
fn ordinal_date(y: i64, ordinal: u32) -> Result<(u32, u32), String> {
    let lengths = [31, if is_leap(y) { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    let mut left = ordinal;
    for (i, len) in lengths.iter().enumerate() {
        if left >= 1 && left <= *len {
            return Ok((i as u32 + 1, left));
        }
        left = left.saturating_sub(*len);
    }
    Err(format!("day {ordinal} of {y} doesn't exist"))
}

/// The `time` crate's serde forms: its human-readable string
/// (`2026-12-05 10:00:00.0 +00:00:00`), or its tuple
/// (`[year, ordinal, hour, minute, second, nanosecond, offset h, m, s]`).
fn parse_time_crate(v: &J, with_offset: bool) -> Result<Instant, String> {
    match v {
        J::String(s) => {
            let mut parts = s.split(' ');
            let (date, time) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
            let offset = if with_offset { parse_offset(parts.next().unwrap_or("Z"))? } else { 0 };
            parse_date_time(date, time, offset)
        }
        J::Array(a) => {
            let n = |i: usize| a.get(i).and_then(J::as_i64).ok_or_else(|| format!("not a time tuple: {v}"));
            let (mo, d) = ordinal_date(n(0)?, n(1)? as u32)?;
            let offset = if with_offset { n(6)? * 3600 + n(7)? * 60 + n(8)? } else { 0 };
            from_parts(n(0)?, mo, d, n(2)? as u32, n(3)? as u32, n(4)? as u32, n(5)? as u32, offset)
        }
        _ => Err(format!("not a time: {v}")),
    }
}

/// A time field's value, as serde wrote it in JSON, as an instant.
pub fn read(repr: TimeRepr, v: &J) -> Result<Instant, String> {
    let int = || v.as_i64().ok_or_else(|| format!("not an integer time: {v}"));
    match repr {
        TimeRepr::SystemTime => {
            let secs = v.get("secs_since_epoch").and_then(J::as_i64).ok_or_else(|| format!("not a SystemTime: {v}"))?;
            let nanos = v.get("nanos_since_epoch").and_then(J::as_u64).unwrap_or(0) as u32;
            Ok(Instant { secs, nanos })
        }
        TimeRepr::Rfc3339 => parse_rfc3339(v.as_str().ok_or_else(|| format!("not an RFC 3339 string: {v}"))?),
        TimeRepr::NaiveIso => parse_naive(v.as_str().ok_or_else(|| format!("not an ISO date and time: {v}"))?),
        TimeRepr::TimeOffset => parse_time_crate(v, true),
        TimeRepr::TimePrimitive => parse_time_crate(v, false),
        TimeRepr::EpochMs => {
            let ms = int()?;
            Ok(Instant { secs: ms.div_euclid(1000), nanos: (ms.rem_euclid(1000) * 1_000_000) as u32 })
        }
        TimeRepr::EpochS => Ok(Instant { secs: int()?, nanos: 0 }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn dates_round_trip() {
        for days in [-1_000_000, -1, 0, 1, 365, 10_957, 20_000, 2_932_896] {
            let (y, m, d) = civil_from_days(days);
            assert_eq!(days_from_civil(y, m, d), days);
        }
        assert_eq!(days_from_civil(2000, 3, 1), 11_017);
    }

    #[test]
    fn every_representation_reads() {
        let want = Instant { secs: 1_764_928_800, nanos: 500_000_000 }; // 2025-12-05 10:00:00.5 UTC
        assert_eq!(format_utc(want), "2025-12-05 10:00:00.500000");
        assert_eq!(read(TimeRepr::SystemTime, &json!({"secs_since_epoch": 1_764_928_800u64, "nanos_since_epoch": 500_000_000})).unwrap(), want);
        assert_eq!(read(TimeRepr::Rfc3339, &json!("2025-12-05T11:00:00.5+01:00")).unwrap(), want);
        assert_eq!(read(TimeRepr::NaiveIso, &json!("2025-12-05T10:00:00.5")).unwrap(), want);
        assert_eq!(read(TimeRepr::TimeOffset, &json!("2025-12-05 10:00:00.5 +00:00:00")).unwrap(), want);
        assert_eq!(read(TimeRepr::TimeOffset, &json!([2025, 339, 10, 0, 0, 500_000_000, 0, 0, 0])).unwrap(), want);
        assert_eq!(read(TimeRepr::TimePrimitive, &json!([2025, 339, 10, 0, 0, 500_000_000])).unwrap(), want);
        assert_eq!(read(TimeRepr::EpochMs, &json!(1_764_928_800_500i64)).unwrap(), want);
        assert_eq!(read(TimeRepr::EpochS, &json!(-1)).unwrap(), Instant { secs: -1, nanos: 0 });
        assert_eq!(format_utc(Instant { secs: -1, nanos: 0 }), "1969-12-31 23:59:59.000000");
    }
}
