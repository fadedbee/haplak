//! The models: the tables the shop's database holds, one module each.

mod basket;
mod order;
mod product;
mod task;

pub use basket::{Basket, BasketIndex, Line};
pub use order::{Order, OrderIndex, OrderLine};
pub use product::{Product, ProductIndex};
pub use task::{Task, TaskIndex};

// haplak: models
