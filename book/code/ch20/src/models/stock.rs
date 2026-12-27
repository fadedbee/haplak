//! A product, with how many of it baskets hold and orders have sold.

use super::{BasketLineSum, OrderLineSum, Product};

// ANCHOR: stock
/// A product, with how many of it baskets hold and how many have been
/// sold: read and watched as a product is, by its id. Nothing is stored
/// for it.
#[haplak::db_view(of = Product)]
#[derive(Clone, Debug, PartialEq)]
pub struct Stock {
    /// The product's row: its fields are the view's too (`stock.name`).
    #[row]
    pub product: Product,
    /// How many of it baskets hold: the total the database keeps.
    #[sum(BasketLineSum::quantity_by_product)]
    pub held: u32,
    /// How many can still be put in a basket.
    #[value(product.stock - held)]
    pub available: u32,
    /// How many have been sold, over all the orders.
    #[sum(OrderLineSum::quantity_by_product)] // <1>
    pub sold: u64,
}
// ANCHOR_END: stock
