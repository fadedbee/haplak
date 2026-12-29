//! Haplak's cluster configs: every node's config file for a cluster, as JSON. Apps write
//! them with `shop cluster-config` (for a cluster on one machine, from [`DevConfig`]), and
//! the creator with `haplak deploy init` (for real machines), through the same
//! [`pure::cluster`], so both write the same configs.
//!
//! This crate knows the configs' shape, not their types: `haplak::Config` is built from the
//! consensus, database and mail crates' configs, which this crate doesn't depend on (so the
//! creator stays light). `haplak`'s tests check that every config written here parses as a
//! `haplak::Config`.
//!
//! It also has what a deployed node and haplak-mux, in front of it, share: each node's
//! [`RouteConfig`] (its `route.json`), the PROXY protocol's codec ([`pure::proxy`]), and how
//! both limit their connections ([`pure::network`], [`Counted`]).

mod limits;
pub mod pure;

use std::io::Read;

pub use crate::pure::cluster::{LETS_ENCRYPT, LETS_ENCRYPT_STAGING, Layout, Place, Public, configs, deploy_layout, dev_layout, etc, node_count_problem, var};
pub use crate::pure::config::{DeployConfig, DevConfig, is_staging, staging_zone};
pub use crate::limits::{Counted, Seldom};
pub use crate::pure::host::Host;
pub use crate::pure::network::{Full, Network, Open, TcpLimits};
pub use crate::pure::route::{BLOCK, DEFAULT_TARGET, FIRST_CLAIMED, Form, MUX, PORT_BLOCK, RouteConfig, STAGING, TARGETS, block_size, debian_arch, package_name, suggest_port_base};
pub use crate::pure::overlay::overlay;

/// A new secret: 32 random bytes, as 64 hex digits (from the operating system's generator).
pub fn new_secret() -> std::io::Result<String> {
    let mut bytes = [0u8; 32];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}
