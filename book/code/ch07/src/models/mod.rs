//! The models: the tables the shop's database holds, one module each.

mod basket;
mod product;

pub use basket::{Basket, Line};
pub use product::{Product, ProductIndex};

// haplak: models
