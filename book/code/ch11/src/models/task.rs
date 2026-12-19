//! Work done on a schedule, once for the whole cluster.

use haplak::db::ClusterTime;
use serde::{Deserialize, Serialize};

// ANCHOR: task
/// A scheduled task, and when it's next to be done.
#[haplak::model(table_id = 4, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Task {
    #[primary_key]
    pub name: String,
    #[deadline]
    pub next_at: ClusterTime,
}
// ANCHOR_END: task
