//! Pure code: no IO, clocks, threads or randomness.  Times and random
//! values are passed in.

#![deny(
    clippy::disallowed_macros,
    clippy::disallowed_methods,
    clippy::disallowed_types
)]

pub mod asset;
pub mod client;
pub mod cookie;
pub mod error;
pub mod figures;
pub mod flash;
pub mod form;
pub mod html;
pub mod i18n;
pub mod leave;
pub mod params;
pub mod protocol;
pub mod rate;
pub mod ready;
pub mod rehome;
pub mod rendered;
pub mod route;
pub mod sockets;
pub mod template;
pub mod token;
pub mod upload;
