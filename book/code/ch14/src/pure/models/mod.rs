//! The models: the tables the shop's database holds, one module each, and
//! the view of a product with what baskets hold, and orders sold, of it.

mod basket;
pub mod old;
mod order;
mod product;
mod stock;
mod task;
mod word;

pub use basket::{Basket, BasketIndex, BasketLine, BasketLineSum};
pub use order::{
    Delivery, Order, OrderIndex, OrderLine, OrderLineSum, OrderSum,
};
pub use product::{Product, ProductIndex};
pub use stock::Stock;
pub use task::{Task, TaskIndex};
pub use word::Word;

// haplak: models
