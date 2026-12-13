//! An order: what a customer bought, at what price.

use super::Product;
use haplak::auth::User;
use haplak::db::Ref;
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
    /// Who bought it: none once they've asked to be forgotten. (An
    /// `Option<Ref>` is cleared when the row it names is removed.)
    pub customer: Option<Ref<User>>,
    pub lines: Vec<OrderLine>,
    pub total_pence: u64,
    /// When it was placed, in ms since 1970, by the clock of the node
    /// that took it.
    #[sql(timestamp_ms)]
    pub placed_ms: u64,
    /// The card payment's reference, from the card check: a key in the
    /// card processor's system, which no node can see, so a plain `String`
    /// that nothing checks.
    pub payment: String,
    /// Where it goes: personal data, so left out of exports (but for
    /// backups), and deleted when the customer asks to be forgotten.
    #[export(skip)]
    pub delivery: Option<Address>,
}

/// A delivery address.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Address {
    pub name: String,
    pub street: String,
    pub town: String,
    pub postcode: String,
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
