//! Pure code: no files, clocks or randomness.

#![deny(
    clippy::disallowed_macros,
    clippy::disallowed_methods,
    clippy::disallowed_types
)]

pub mod cluster;
pub mod config;
pub mod firewall;
pub mod host;
pub mod network;
pub mod overlay;
pub mod proxy;
pub mod route;
