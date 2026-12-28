//! Which model versions each node's code knows, so a migration waits until every node can
//! read and write the version it migrates to.

use haplak_db::TableId;
use serde::{Deserialize, Serialize};

/// One model that one node's code knows, at which version: each node keeps a row for every
/// model it was started with, brought up to date as it starts.
///
/// (Table 65 200 held these before haplak 0.4.0, as a list in a row for each node.)
#[haplak_db::model(table_id = 65_202, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct KnownModel {
    #[primary_key]
    #[index]
    pub node: u16,
    #[primary_key]
    pub model: TableId,
    pub version: u32,
}

/// What node `node` must change in its rows (`said`) for them to say that its code knows
/// `known`: the models to delete, which its code no longer has, and the rows to write.
pub fn to_say(node: u16, known: &[(TableId, u32)], said: &[KnownModel]) -> (Vec<TableId>, Vec<KnownModel>) {
    let gone = said.iter().map(|r| r.model).filter(|m| !known.iter().any(|(k, _)| k == m)).collect();
    let rows = known.iter().map(|&(model, version)| KnownModel { node, model, version });
    (gone, rows.filter(|row| !said.contains(row)).collect())
}

/// Whether every one of `nodes` nodes has said its code knows `model` at `version` or later.
/// A node that hasn't written its rows (older code, or not started since) doesn't know it.
pub fn every_node_knows(rows: &[KnownModel], nodes: u16, model: TableId, version: u32) -> bool {
    (0..nodes).all(|n| rows.iter().any(|r| r.node == n && r.model == model && r.version >= version))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(node: u16, model: TableId, version: u32) -> KnownModel {
        KnownModel { node, model, version }
    }

    #[test]
    fn a_migration_waits_for_every_node() {
        assert!(!every_node_knows(&[row(0, 1, 2), row(1, 1, 2)], 3, 1, 2), "node 2 hasn't said");
        assert!(!every_node_knows(&[row(0, 1, 2), row(1, 1, 2), row(2, 1, 1)], 3, 1, 2), "node 2 knows only 1");
        assert!(every_node_knows(&[row(0, 1, 2), row(1, 1, 3), row(2, 1, 2)], 3, 1, 2));
        assert!(!every_node_knows(&[row(0, 1, 2), row(1, 1, 2), row(2, 1, 2)], 3, 7, 1), "another model");
    }

    #[test]
    fn a_node_writes_only_what_has_changed() {
        let known = [(1, 1), (2, 3)];
        assert_eq!(to_say(0, &known, &[]), (vec![], vec![row(0, 1, 1), row(0, 2, 3)]), "its first start");
        let said = [row(0, 1, 1), row(0, 2, 3)];
        assert_eq!(to_say(0, &known, &said), (vec![], vec![]), "the same code again: nothing");
        assert_eq!(to_say(0, &[(1, 2)], &said), (vec![2], vec![row(0, 1, 2)]), "model 1 raised, and model 2 gone");
    }
}
