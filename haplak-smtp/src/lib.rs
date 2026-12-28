//! SMTP: receiving and sending email.
//!
//! The protocol is in [`pure`], as state machines that do no IO: [`pure::server::Session`]
//! and [`pure::client::Session`], with addresses, replies, bounces ([`pure::dsn`]),
//! forwarding addresses ([`pure::srs`]) and MTA-STS policies ([`pure::mta_sts`]). [`server`]
//! and [`client`] run them over tokio's streams. What to accept, where to keep it and when to
//! try again are the caller's.

pub mod client;
pub mod pure;
pub mod server;
pub mod stream;
