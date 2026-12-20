//! The models: the tables the shop's database holds, one module each.

mod basket;
pub mod old;
mod order;
mod product;
mod task;
mod word;

pub use basket::{Basket, BasketIndex, Line};
pub use order::{Address, Order, OrderIndex, OrderLine, OrderSum};
pub use product::{Product, ProductIndex};
pub use task::{Task, TaskIndex};
pub use word::Word;

// haplak: models
