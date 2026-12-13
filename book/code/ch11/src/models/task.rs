//! Work done on a schedule, once for the whole cluster.

use serde::{Deserialize, Serialize};

// ANCHOR: task
/// A scheduled task, and the last day it ran: the row every node's
/// attempt to run it must write, so only one of them does.
#[haplak::model(table_id = 4, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Task {
    #[primary_key]
    pub name: String,
    /// Days since 1970, in UTC.
    pub last_day: u64,
}
// ANCHOR_END: task
