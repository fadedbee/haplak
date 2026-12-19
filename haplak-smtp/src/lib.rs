//! SMTP: receiving and sending email.
//!
//! The protocol is in [`core`], as state machines that do no IO: [`core::server::Session`]
//! and [`core::client::Session`], with addresses, replies, bounces ([`core::dsn`]),
//! forwarding addresses ([`core::srs`]) and MTA-STS policies ([`core::mta_sts`]). [`server`]
//! and [`client`] run them over tokio's streams. What to accept, where to keep it and when to
//! try again are the caller's.

pub mod client;
pub mod core;
pub mod server;
pub mod stream;
