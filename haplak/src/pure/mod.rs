//! Pure code: no files, sockets, clocks or threads.

#![deny(
    clippy::disallowed_macros,
    clippy::disallowed_methods,
    clippy::disallowed_types
)]

pub mod code;
pub mod data;
pub mod health;
pub mod places;
pub mod https;
pub mod metrics;
pub mod naming;
pub mod open;
pub mod rehome;
pub mod security;
pub mod status;
