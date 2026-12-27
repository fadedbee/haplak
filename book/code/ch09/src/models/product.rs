//! A product the shop sells.

use super::BasketLineSum;
use haplak::view::Money;
use serde::{Deserialize, Serialize};

// ANCHOR: product
/// A product the shop sells.
#[haplak::model(table_id = 1, version = 1)] // <1>
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)] // <2>
pub struct Product {
    /// Its id, 1, 2, 3: given by the database as it's added.
    #[primary_key(serial)] // <3>
    pub id: u64,
    /// Its code, on its label: `brown-betty-4`. No two share one.
    #[index(unique)] // <4>
    pub code: String,
    pub name: String,
    /// Its price, in pence.
    #[index] // <5>
    pub price_pence: u64,
    // ANCHOR: stock
    /// How many the shop has, on its shelves or in baskets: never fewer
    /// than its basket lines hold.
    #[at_least(BasketLineSum::quantity_by_product)]
    pub stock: u32,
    // ANCHOR_END: stock
    pub description: String,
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
}
// ANCHOR_END: price
