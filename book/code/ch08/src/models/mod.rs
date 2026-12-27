//! The models: the tables the shop's database holds, one module each, and
//! the view of a product with what baskets hold of it.

mod basket;
mod product;
mod stock;

pub use basket::{Basket, BasketLine, BasketLineSum};
pub use product::{Product, ProductIndex};
pub use stock::Stock;

// haplak: models
