//! An order: what a customer bought, at what price.

use super::Product;
use haplak::auth::User;
use haplak::db::{AgreedTime, Date, Ref};
use serde::{Deserialize, Serialize};

// ANCHOR: order
/// What a customer bought, at the prices they saw.
#[haplak::model(table_id = 3, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Order {
    /// Its number, 1, 2, 3: given by the database as the order is placed
    /// (a serial key, Chapter 3).
    #[primary_key(serial)]
    pub id: u64,
    /// Who bought it: a checked reference, like a basket line's.
    pub customer: Ref<User>,
    pub lines: Vec<OrderLine>,
    /// What it cost. The database keeps each day's total of these (a
    /// sum, by the day it was placed): the takings.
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

/// So many of one product, at its price when ordered: the product, for who
/// it is (a checked reference), and its name and price then, for history.
#[haplak::embedded]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct OrderLine {
    pub product: Ref<Product>,
    pub name: String,
    pub quantity: u32,
    pub price_pence: u64,
}
// ANCHOR_END: order
