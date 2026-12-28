//! Pure code: no files, network, clocks or randomness, so it is tested
//! without starting anything.

#![deny(
    clippy::disallowed_macros,
    clippy::disallowed_methods,
    clippy::disallowed_types
)]

pub mod basket;
pub mod brewing;
pub mod card;
pub mod catalogue;
pub mod checkout;
pub mod components;
pub mod daily;
pub mod models;
pub mod pages;
pub mod paths;
pub mod picture;
pub mod product_form;
pub mod search;
pub mod settings;
pub mod stock;
