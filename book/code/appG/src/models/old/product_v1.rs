//! `Product` as version 1 stored it (Chapters 3 to 13).

use haplak::db::Blob;
use serde::{Deserialize, Serialize};

// ANCHOR: v1
/// A product, as version 1 stored it. (The bound on its stock isn't
/// repeated: the shop only reads these rows now, and never writes one.)
#[haplak::model(
    table_id = 1,
    version = 1,
    index(name = "on_sale", by = ProductV1::on_sale, key = u64, optional)
)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ProductV1 {
    #[primary_key(serial)]
    pub id: u64,
    #[index(unique)]
    pub code: String,
    pub name: String,
    pub price_pence: u64,
    pub stock: u32,
    pub description: String,
    #[blob]
    pub picture: Option<Blob>,
    #[serde(default)]
    pub discontinued: bool,
}

impl ProductV1 {
    fn on_sale(&self) -> Option<u64> {
        (!self.discontinued).then_some(self.price_pence)
    }
}
// ANCHOR_END: v1
