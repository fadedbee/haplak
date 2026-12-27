//! A visitor's basket, and its lines: a table each.

use super::Product;
use haplak::db::{ClusterTime, Ref};
use serde::{Deserialize, Serialize};

// ANCHOR: basket
/// A visitor's basket: what they mean to buy. Its lines are rows of their
/// own, in the basket lines table.
#[haplak::model(table_id = 2, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Basket {
    /// Its id, which the visitor's session cookie carries.
    #[primary_key]
    pub id: String,
    /// When it's emptied, if it's left alone until then.
    #[deadline]
    pub empty_at: ClusterTime,
}

/// So many of one product, in one basket.
#[haplak::model(table_id = 3, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct BasketLine {
    /// The basket it's in.
    #[primary_key] // <1>
    #[reference(on_delete = "cascade")] // <2>
    pub basket: Ref<Basket>,
    /// The product it holds.
    #[primary_key]
    pub product: Ref<Product>, // <3>
    /// How many: the database keeps their total for each product.
    #[sum(by = product)] // <4>
    pub quantity: u32,
}
// ANCHOR_END: basket
