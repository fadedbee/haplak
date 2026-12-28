//! haplak-mail's pure code: no IO, clocks or threads (times are passed in).

#![deny(
    clippy::disallowed_macros,
    clippy::disallowed_methods,
    clippy::disallowed_types
)]

pub mod message;
pub mod outbox;
