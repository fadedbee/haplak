//! QuePaxa consensus replicating a log of strings.
//!
//! Use it as a library by building a [`NodeConfig`] (no config file needed)
//! and calling [`spawn`].  Every node of a cluster needs the same secret, of
//! at least 32 bytes:
//!
//! ```no_run
//! let cfg = haplak_consensus::NodeConfig { id: 0, secret_file: Some("node-secret".into()), ..Default::default() };
//! let node = haplak_consensus::spawn(cfg).unwrap();
//! let (slot, _id) = node.submit_wait("hello", std::time::Duration::from_secs(5)).unwrap();
//! println!("committed at slot {slot}: {:?}", node.log());
//! node.shutdown().unwrap();
//! ```
//!
//! The protocol itself lives in [`pure`], which is free of IO and time, and
//! is shared by the real runtime ([`runtime`]) and the simulator ([`sim`]).

/// A node secret for tests, benches and examples, whose nodes are all on one
/// machine and hold nothing that matters.  It's published, so it's no secret:
/// a real cluster needs one of its own, which `haplak cluster-config` and
/// `haplak deploy init` write.
pub const TEST_SECRET: &str = "a published secret, for tests on one machine only";

pub mod client;
pub mod config;
pub mod pure;
pub mod disk;
#[cfg(feature = "dns")]
pub mod dns;
pub mod net;
pub mod poll;
pub mod runtime;
pub mod blobs;
#[cfg(feature = "cli")]
pub mod sim;
pub mod snapshots;
pub mod storage;

pub use config::{CompactionConfig, NodeConfig, Peer, BlobsConfig};
pub use pure::params::Timing;
pub use pure::types::{CmdId, Entry, NodeId, Slot};
pub use pure::base::Base;
pub use pure::log::Log;
pub use pure::blob::{Commitment, Item};
pub use blobs::{Content, ItemState, Blobs, BlobCounts, BlobReader};
pub use pure::txt::TxtRecord;
#[cfg(feature = "dns")]
pub use pure::dns::records::{AppData, AppRecord};
pub use pure::digest::Verdict;
pub use runtime::{spawn, DigestHandle, Feed, Incoming, LogEvent, NodeHandle, NodeStatus, PeerStatus, SnapshotProgress, SnapshotStatus, Status, SubmitResult, TxtHandle};
pub use snapshots::SnapshotSource;
