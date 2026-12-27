//! An order, and its lines: what a customer bought, at what price. A table
//! each.

use super::Product;
use haplak::auth::User;
use haplak::db::{AgreedTime, Date, Ref};
use serde::{Deserialize, Serialize};

// ANCHOR: order
/// An order a customer placed. What they bought is rows of its own, in the
/// order lines table.
#[haplak::model(table_id = 4, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Order {
    /// Its number, 1, 2, 3: given by the database as the order is placed
    /// (a serial key, Chapter 3).
    #[primary_key(serial)]
    pub id: u64,
    /// Who bought it: a checked reference, like a basket line's.
    pub customer: Ref<User>,
    /// What the lines came to: what the card was checked for. The database
    /// keeps each day's total of these (a sum, by the day the order was
    /// placed): the takings.
    #[sum(by = placed_on)]
    pub total_pence: u64,
    /// When the cluster agreed to it: filled in by the database.
    pub placed_at: AgreedTime,
    /// The day it was placed (in UTC), decided before its transaction.
    #[index]
    pub placed_on: Date,
    /// The card payment's reference, from the card check: a key in the
    /// card processor's system, which no node can see, so a plain `String`
    /// that nothing checks.
    pub payment: String,
}

/// So many of one product, in one order: the product, for which it is, and
/// its name and price then, for history.
#[haplak::model(table_id = 5, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct OrderLine {
    /// The order it's in.
    #[primary_key]
    #[reference(on_delete = "cascade")]
    pub order: Ref<Order>,
    /// The product bought.
    #[primary_key]
    pub product: Ref<Product>,
    pub name: String,
    /// How many: the database keeps their total for each product.
    #[sum(by = product)]
    pub quantity: u32,
    pub price_pence: u64,
}
// ANCHOR_END: order
