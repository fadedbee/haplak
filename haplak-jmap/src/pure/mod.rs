//! The pure parts of JMAP: no IO, and no clock.

#![deny(
    clippy::disallowed_macros,
    clippy::disallowed_methods,
    clippy::disallowed_types
)]

pub mod build;
pub mod date;
pub mod email;
pub mod error;
pub mod patch;
pub mod query;
pub mod request;
pub mod session;
pub mod size;
pub mod snippet;
