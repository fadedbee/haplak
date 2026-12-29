//! haplak-auth's pure code: no IO, clocks or threads (times are passed in).

#![deny(
    clippy::disallowed_macros,
    clippy::disallowed_methods,
    clippy::disallowed_types
)]

pub mod budget;
pub mod checks;
pub mod lockout;
pub mod models;
pub mod paths;
pub(crate) mod site;
pub mod tokens;
pub mod totp;
