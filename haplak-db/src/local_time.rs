//! This node's own clock, as a type.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// An instant by this node's own clock, which may be wrong: for logs, cookies and things kept
/// in this node's memory. A model can't hold one (it has no `Serialize`): use
/// [`crate::ClusterTime`] or [`crate::AgreedTime`], which one wrong clock can't upset.
///
/// ```compile_fail
/// use haplak_db::LocalTime;
/// use serde::{Deserialize, Serialize};
/// #[haplak_db::model(table_id = 1, version = 1)]
/// #[derive(Serialize, Deserialize)]
/// struct Visit {
///     #[primary_key]
///     id: u64,
///     seen: LocalTime,
/// }
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LocalTime(u64);

impl LocalTime {
    /// What this node's clock says now.
    pub fn now() -> LocalTime {
        LocalTime(SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX)))
    }

    /// Milliseconds since 1970 began, in UTC.
    pub const fn unix_ms(self) -> u64 {
        self.0
    }

    /// How long after `earlier` this is: zero if it is before it.
    pub fn since(self, earlier: LocalTime) -> Duration {
        Duration::from_millis(self.0.saturating_sub(earlier.0))
    }
}

impl std::fmt::Display for LocalTime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        crate::ClusterTime::from_unix_ms(self.0).fmt(f)
    }
}
