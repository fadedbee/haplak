//! POP3 for servers (RFC 1939): commands parsed and the maildrop kept in [`core`], which does
//! no IO, and served by [`server`] over tokio, with storage behind a trait.

pub mod core;
pub mod server;
mod stream;

pub use server::{Config, Item, Maildrop, Refused, Server, Timeouts, Tls, Unavailable, serve};
