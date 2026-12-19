//! Daily work: when it's next due.

use haplak::db::ClusterTime;

// ANCHOR: next
/// The hour of the day (UTC) daily work is done at.
pub const DAILY_HOUR: u8 = 7;

/// The first seven o'clock after `now`.
pub fn next_morning(now: ClusterTime) -> ClusterTime {
    let today = now.date().at_hour(DAILY_HOUR);
    if now < today {
        today
    } else {
        now.date().next().at_hour(DAILY_HOUR)
    }
}
// ANCHOR_END: next

// ANCHOR: tests
#[cfg(test)]
mod tests {
    use super::*;
    use haplak::db::Date;

    #[test]
    fn the_next_morning_is_today_until_seven() {
        let day = Date::new(2026, 12, 31).unwrap();
        let (six, seven) = (day.at_hour(6), day.at_hour(7));
        let new_year = Date::new(2027, 1, 1).unwrap().at_hour(7);
        assert_eq!(next_morning(six), seven);
        assert_eq!(next_morning(seven), new_year); // never now
        assert_eq!(next_morning(day.at_hour(23)), new_year);
    }
}
// ANCHOR_END: tests
