//! Pure code: no IO, no clocks, no randomness.  Times are passed in (unix
//! seconds), and so are random choices.
//!
//! [`order`] is one ACME order as a state machine; [`renew`] decides when
//! to order; [`names`] says where each name's DNS-01 challenge lives;
//! [`jose`], [`b64`], [`der`] and [`http`] are the formats involved.

#![deny(
    clippy::disallowed_macros,
    clippy::disallowed_methods,
    clippy::disallowed_types
)]

pub mod b64;
pub mod der;
pub mod http;
pub mod jose;
pub mod names;
pub mod order;
pub mod renew;
