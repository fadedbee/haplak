//! Daily work: when it's next due.

use haplak::db::ClusterTime;

// ANCHOR: next
/// The first time after `now` that it's `hour` o'clock (UTC).
pub fn next_at(hour: u8, now: ClusterTime) -> ClusterTime {
    let today = now.date().at_hour(hour);
    if now < today {
        today
    } else {
        now.date().next().at_hour(hour)
    }
}
// ANCHOR_END: next

// ANCHOR: tests
#[cfg(test)]
mod tests {
    use super::*;
    use haplak::db::Date;

    #[test]
    fn the_next_seven_is_today_until_seven() {
        let day = Date::new(2026, 12, 31).unwrap();
        let (six, seven) = (day.at_hour(6), day.at_hour(7));
        let new_year = Date::new(2027, 1, 1).unwrap().at_hour(7);
        assert_eq!(next_at(7, six), seven);
        assert_eq!(next_at(7, seven), new_year); // never now
        assert_eq!(next_at(7, day.at_hour(23)), new_year);
    }
}
// ANCHOR_END: tests
