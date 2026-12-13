//! A product the shop sells.

use super::old::ProductV1;
use crate::core::paths;
use haplak::db::Blob;
use haplak::view::Money;
use serde::{Deserialize, Serialize};

// ANCHOR: product
/// A product the shop sells.
#[haplak::model(table_id = 1, version = 2)] // <1>
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Product {
    /// Its code, on its label and in its address: `brown-betty-4`.
    #[primary_key]
    pub code: String,
    pub name: String,
    /// Its price, in pence.
    #[index]
    pub price_pence: u64,
    /// How many the shop has.
    #[index] // <2>
    pub stock: u32,
    pub description: String,
    /// Its picture: a file beside the log, on every node.
    #[blob]
    pub picture: Option<Blob>,
    /// When it was added to the catalogue, in ms since 1970 (0: before
    /// version 2 recorded it).
    #[serde(default)] // <3>
    #[sql(timestamp_ms)]
    #[index]
    pub added_ms: u64,
    /// No longer sold: set only when none is left, on the shelf or in a
    /// basket. A product is never deleted, since orders name it.
    #[serde(default)]
    pub discontinued: bool,
}
// ANCHOR_END: product

// ANCHOR: upgrade
/// A product as version 1 stored it, as version 2: added before the
/// shop recorded when.
impl From<ProductV1> for Product {
    fn from(old: ProductV1) -> Product {
        Product {
            code: old.code,
            name: old.name,
            price_pence: old.price_pence,
            stock: old.stock,
            description: old.description,
            picture: old.picture,
            added_ms: 0,
            discontinued: old.discontinued,
        }
    }
}
// ANCHOR_END: upgrade

// ANCHOR: price
impl Product {
    /// Its price, shown in the viewer's language: `£24.00`.
    pub fn price(&self) -> Money {
        Money::gbp(self.price_pence as i64)
    }

    // ANCHOR: picture
    /// Where its picture is served, if it has one. The address names this
    /// picture's contents, so it can be cached for good, and a new picture
    /// has a new address.
    pub fn picture_path(&self) -> Option<String> {
        let file = self.picture.as_ref()?;
        let version = &file.commitment().hex()[..16];
        Some(paths::picture(&self.code, version))
    }
    // ANCHOR_END: picture
}
// ANCHOR_END: price
