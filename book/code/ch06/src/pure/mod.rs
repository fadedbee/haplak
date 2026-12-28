//! Pure code: no files, network, clocks or randomness, so it is tested
//! without starting anything.

#![deny(
    clippy::disallowed_macros,
    clippy::disallowed_methods,
    clippy::disallowed_types
)]

pub mod basket;
pub mod brewing;
pub mod catalogue;
pub mod models;
pub mod paths;
pub mod product_form;
pub mod stock;
