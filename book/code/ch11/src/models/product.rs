//! A product the shop sells.

use haplak::view::Money;
use serde::{Deserialize, Serialize};

// ANCHOR: product
// ANCHOR: on_sale
/// A product the shop sells.
#[haplak::model(
    table_id = 1,
    version = 1,
    index(name = "on_sale", by = Product::on_sale, key = u64, optional)
)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Product {
    // ANCHOR_END: on_sale
    /// Its id, 1, 2, 3: given by the database as it's added.
    #[primary_key(serial)]
    pub id: u64,
    /// Its code, on its label: `brown-betty-4`. No two share one.
    #[index(unique)]
    pub code: String,
    pub name: String,
    /// Its price, in pence.
    pub price_pence: u64,
    /// How many the shop has.
    pub stock: u32,
    pub description: String,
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

    // ANCHOR: on_sale_key
    /// What the `on_sale` index is in order of: the price of a product
    /// still sold, and nothing for one that isn't.
    fn on_sale(&self) -> Option<u64> {
        (!self.discontinued).then_some(self.price_pence)
    }
    // ANCHOR_END: on_sale_key
}
// ANCHOR_END: price
