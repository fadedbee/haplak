//! QuePaxa consensus replicating a log of strings.
//!
//! Use it as a library by building a [`NodeConfig`] (no config file needed)
//! and calling [`spawn`]:
//!
//! ```no_run
//! let cfg = haplak_consensus::NodeConfig { id: 0, ..Default::default() };
//! let node = haplak_consensus::spawn(cfg).unwrap();
//! let (slot, _id) = node.submit_wait("hello", std::time::Duration::from_secs(5)).unwrap();
//! println!("committed at slot {slot}: {:?}", node.log());
//! node.shutdown().unwrap();
//! ```
//!
//! The protocol itself lives in [`pure`], which is free of IO and time, and
//! is shared by the real runtime ([`runtime`]) and the simulator ([`sim`]).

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
