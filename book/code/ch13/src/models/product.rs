//! A product the shop sells.

use crate::core::paths;
use haplak::db::Blob;
use haplak::view::Money;
use serde::{Deserialize, Serialize};

// ANCHOR: product
/// A product the shop sells.
#[haplak::model(table_id = 1, version = 1)] // <1>
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)] // <2>
pub struct Product {
    /// Its code, on its label and in its address: `brown-betty-4`.
    #[primary_key] // <3>
    pub code: String,
    pub name: String,
    /// Its price, in pence.
    #[index] // <4>
    pub price_pence: u64,
    /// How many the shop has.
    pub stock: u32,
    pub description: String,
    /// Its picture: a file beside the log, on every node.
    #[blob] // <5>
    pub picture: Option<Blob>,
    /// No longer sold: set only when none is left, on the shelf or in a
    /// basket. A product is never deleted, since orders name it.
    #[serde(default)]
    pub discontinued: bool,
}
// ANCHOR_END: product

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
