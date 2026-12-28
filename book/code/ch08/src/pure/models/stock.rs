//! A product, with how many of it baskets hold.

use super::{BasketLineSum, Product};

// ANCHOR: stock
/// A product, with how many of it baskets hold: read and watched as a
/// product is, by its id. Nothing is stored for it.
#[haplak::db_view(of = Product)] // <1>
#[derive(Clone, Debug, PartialEq)]
pub struct Stock {
    /// The product's row: its fields are the view's too (`stock.name`).
    #[row]
    pub product: Product,
    /// How many of it baskets hold: the total the database keeps.
    #[sum(BasketLineSum::quantity_by_product)] // <2>
    pub held: u32,
    /// How many can still be put in a basket.
    #[value(product.stock - held)] // <3>
    pub available: u32,
}
// ANCHOR_END: stock
