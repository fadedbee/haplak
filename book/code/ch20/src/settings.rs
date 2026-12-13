//! The shop's own settings: flags of its binary, and fields of the config
//! file's `"app"` object, from one struct.

use haplak::clap;
use serde::{Deserialize, Serialize};

// ANCHOR: settings
/// What the shop's staff may want to change without a new build.
#[derive(Clone, Debug, Serialize, Deserialize, clap::Args)]
#[serde(default, deny_unknown_fields)] // <1>
pub struct Settings {
    /// The hour of the day (UTC) the low-stock report is sent from.
    #[arg(long, default_value_t = 7, value_name = "HOUR")] // <2>
    pub report_hour: u64,
    /// A product with this many or fewer in stock is low: marked on the
    /// stock page, and in the daily report.
    #[arg(long, default_value_t = 3, value_name = "COUNT")]
    pub low_stock: u32,
}

impl Default for Settings {
    fn default() -> Settings {
        haplak::config::defaults() // <3>
    }
}
// ANCHOR_END: settings

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_defaults_are_the_flags_defaults() {
        let s = Settings::default();
        assert_eq!((s.report_hour, s.low_stock), (7, 3));
        let s: Settings =
            serde_json::from_str(r#"{"low_stock": 5}"#).unwrap();
        assert_eq!((s.report_hour, s.low_stock), (7, 5));
    }
}
