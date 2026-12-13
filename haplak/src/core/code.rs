//! Which model versions each node's code knows, so a migration waits until every node can
//! read and write the version it migrates to.

use haplak_db::TableId;
use serde::{Deserialize, Serialize};

/// What one node's code knows: every model it was started with, and its version. Each node
/// writes its own row as it starts.
#[haplak_db::model(table_id = 65_200, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct NodeCode {
    #[primary_key]
    pub node: u16,
    pub models: Vec<(TableId, u32)>,
}

/// Whether every one of `nodes` nodes has said its code knows `model` at `version` or later.
/// A node that hasn't written a row (older code, or not started since) doesn't know it.
pub fn every_node_knows(rows: &[NodeCode], nodes: u16, model: TableId, version: u32) -> bool {
    (0..nodes).all(|n| rows.iter().any(|r| r.node == n && r.models.iter().any(|&(m, v)| m == model && v >= version)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_migration_waits_for_every_node() {
        let row = |node, version| NodeCode { node, models: vec![(1, version)] };
        assert!(!every_node_knows(&[row(0, 2), row(1, 2)], 3, 1, 2), "node 2 hasn't said");
        assert!(!every_node_knows(&[row(0, 2), row(1, 2), row(2, 1)], 3, 1, 2), "node 2 knows only 1");
        assert!(every_node_knows(&[row(0, 2), row(1, 3), row(2, 2)], 3, 1, 2));
        assert!(!every_node_knows(&[row(0, 2), row(1, 2), row(2, 2)], 3, 7, 1), "another model");
    }
}
