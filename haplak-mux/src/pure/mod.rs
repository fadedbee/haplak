//! Pure code: no sockets, files or clocks.

#![deny(
    clippy::disallowed_macros,
    clippy::disallowed_methods,
    clippy::disallowed_types
)]

pub mod dns;
pub mod ports;
pub mod sniff;
pub mod table;
