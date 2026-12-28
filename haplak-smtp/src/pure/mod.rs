//! SMTP without IO, clocks or randomness: bytes and answers go in, and what to do next
//! comes out.

#![deny(
    clippy::disallowed_macros,
    clippy::disallowed_methods,
    clippy::disallowed_types
)]

pub mod address;
pub mod client;
pub mod data;
pub mod dsn;
pub mod lines;
pub mod mta_sts;
pub mod reply;
pub mod route;
pub mod server;
pub mod srs;
