//! A visitor's basket.

use super::Product;
use haplak::db::Ref;
use serde::{Deserialize, Serialize};

// ANCHOR: basket
/// A visitor's basket: what they mean to buy. Its products are held for
/// it, out of the shop's stock, until they buy them or put them back.
#[haplak::model(table_id = 2, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Basket {
    /// Its id, which the visitor's session cookie carries.
    #[primary_key]
    pub id: String,
    pub lines: Vec<Line>,
    /// When it last changed, in ms since 1970, by the clock of the node
    /// that changed it: so a basket left alone can be emptied.
    pub changed_ms: u64,
}

/// So many of one product.
#[haplak::embedded] // <1>
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Line {
    /// A checked reference (foreign key) to a row of the products table.
    pub product: Ref<Product>, // <2>
    pub quantity: u32,
}
// ANCHOR_END: basket
