//! The models: the tables the shop's database holds, one module each, and
//! the view of a product with what baskets hold of it.

mod basket;
mod order;
mod product;
mod stock;
mod task;

pub use basket::{Basket, BasketIndex, BasketLine, BasketLineSum};
pub use order::{Order, OrderIndex, OrderLine};
pub use product::{Product, ProductIndex};
pub use stock::Stock;
pub use task::{Task, TaskIndex};

// haplak: models
