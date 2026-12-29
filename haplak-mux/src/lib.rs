//! haplak-mux: many clustered Haplak apps on one host. It owns ports 443, 80 and 53, learns
//! from `/etc/haplak/*/route.json` which app nodes are installed on the host, and forwards
//! each connection or query to the right one by TLS SNI, HTTP `Host` or DNS query name,
//! decrypting nothing. A route may also claim other public ports whole (a mail server's 25,
//! 587 and others), each forwarded to it by port alone: one package per port on a host.
//! Apps listen on loopback ports of their own, and read the PROXY protocol header it sends,
//! so they see each client's address.
//!
//! ```text
//! haplak-mux                       serve (systemd passes the sockets)
//! haplak-mux check FILE            whether FILE's route fits with the host's others
//! haplak-mux status                each route, whether its node answers, the last refusal
//! haplak-mux ports [--apply]       the socket unit for the ports routes claim
//! haplak-mux firewall [--apply]    the host's firewall, from the routes
//! ```

pub mod cli;
pub mod config;
mod idle;
pub mod pure;
pub mod listeners;
pub mod routes;
pub mod serve;

pub use crate::config::MuxConfig;
pub use crate::serve::{Mux, serve};
