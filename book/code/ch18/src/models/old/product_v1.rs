//! `Product` as version 1 stored it (Chapters 3 to 13).

use haplak::db::Blob;
use serde::{Deserialize, Serialize};

// ANCHOR: v1
/// A product, as version 1 stored it.
#[haplak::model(table_id = 1, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ProductV1 {
    #[primary_key]
    pub code: String,
    pub name: String,
    #[index]
    pub price_pence: u64,
    pub stock: u32,
    pub description: String,
    #[blob]
    pub picture: Option<Blob>,
    #[serde(default)]
    pub discontinued: bool,
}
// ANCHOR_END: v1
