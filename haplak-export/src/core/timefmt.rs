//! Times: reading a model's (`haplak_db::core::time`) into a UTC instant, and writing one as
//! SQL wants it, with no date library.
//!
//! Pure: no IO, clocks or threads.

use serde_json::Value as J;

/// A UTC instant: seconds since the Unix epoch, and nanoseconds within the second.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Instant {
    pub secs: i64,
    pub nanos: u32,
}

/// The civil date of a day count since 1970-01-01 (Howard Hinnant's algorithm).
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

/// A time field's value, as serde wrote it in JSON (milliseconds since 1970), as an instant.
pub fn read(v: &J) -> Result<Instant, String> {
    let ms = v.as_u64().ok_or_else(|| format!("not a time in milliseconds: {v}"))?;
    Ok(Instant { secs: (ms / 1000) as i64, nanos: (ms % 1000) as u32 * 1_000_000 })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn dates_are_civil() {
        for (days, date) in [(0, (1970, 1, 1)), (-1, (1969, 12, 31)), (11_016, (2000, 2, 29)), (11_017, (2000, 3, 1)), (2_932_896, (9999, 12, 31))] {
            assert_eq!(civil_from_days(days), date);
        }
    }

    #[test]
    fn a_time_reads() {
        let want = Instant { secs: 1_764_928_800, nanos: 500_000_000 };
        assert_eq!(format_utc(want), "2025-12-05 10:00:00.500000");
        assert_eq!(read(&json!(1_764_928_800_500u64)).unwrap(), want);
        assert!(read(&json!("2025-12-05")).is_err());
        assert!(read(&J::Null).is_err());
        assert_eq!(format_utc(Instant { secs: -1, nanos: 0 }), "1969-12-31 23:59:59.000000");
    }
}
