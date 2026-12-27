//! A product the shop sells.

use super::BasketLineSum;
use crate::core::paths;
use haplak::db::Blob;
use haplak::view::Money;
use serde::{Deserialize, Serialize};

// ANCHOR: product
/// A product the shop sells.
#[haplak::model(
    table_id = 1,
    version = 1,
    index(name = "on_sale", by = Product::on_sale, key = u64, optional)
)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Product {
    /// Its id, 1, 2, 3: given by the database as it's added.
    #[primary_key(serial)]
    pub id: u64,
    /// Its code, on its label: `brown-betty-4`. No two share one.
    #[index(unique)]
    pub code: String,
    pub name: String,
    /// Its price, in pence.
    pub price_pence: u64,
    // ANCHOR: stock
    /// How many the shop has, on its shelves or in baskets: never fewer
    /// than its basket lines hold.
    #[at_least(BasketLineSum::quantity_by_product)]
    pub stock: u32,
    // ANCHOR_END: stock
    pub description: String,
    /// Its picture: a file beside the log, on every node.
    #[blob] // <1>
    pub picture: Option<Blob>,
    /// No longer sold: set only when the shop has none left. A product is
    /// never deleted, since orders name it.
    #[serde(default)]
    pub discontinued: bool,
}
// ANCHOR_END: product

// ANCHOR: price
impl Product {
    /// Its price, shown in the viewer's language: `£24.00`.
    pub fn price(&self) -> Money {
        Money::gbp(self.price_pence)
    }

    // ANCHOR: on_sale_key
    /// What the `on_sale` index is in order of: the price of a product
    /// still sold, and nothing for one that isn't.
    fn on_sale(&self) -> Option<u64> {
        (!self.discontinued).then_some(self.price_pence)
    }
    // ANCHOR_END: on_sale_key

    // ANCHOR: picture
    /// Where its picture is served, if it has one. The address names this
    /// picture's contents, so it can be cached for good, and a new picture
    /// has a new address.
    pub fn picture_path(&self) -> Option<String> {
        let file = self.picture.as_ref()?;
        let version = &file.commitment().hex()[..16];
        Some(paths::picture(self.id, version))
    }
    // ANCHOR_END: picture
}
// ANCHOR_END: price
