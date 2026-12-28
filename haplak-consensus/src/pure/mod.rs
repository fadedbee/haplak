//! Pure protocol code: no IO, no clocks, no threads.
//!
//! Everything in here is deterministic given its inputs (time is passed in as
//! a plain millisecond counter), which is what lets the same code run both in
//! the real UDP/TCP runtime and in the discrete-event simulator.
//!
//! [`node::NodeCore`] coordinates the components: [`recorder`] (the ISRs),
//! [`proposer`] (Algorithm 4 for one slot), [`learner`] (the log and what is
//! known to be decided), [`pending`] (commands not yet decided), [`hedging`]
//! (when to propose) and [`catchup`] (fetching missing entries).  [`codec`],
//! [`frame`] and [`replay`] turn messages into authenticated frames and back,
//! [`session`] agrees encryption's short-lived keys, [`link`] seals
//! outbound messages and checks inbound frames, and [`rtt`] measures the
//! round trip to each peer from the timestamps frames carry, and [`clock`]
//! how far each peer's clock is from this node's, for cluster time.  [`durable`] is what is kept on disk
//! and the rules for keeping it.  [`txt`] holds the short-lived TXT records
//! that every node's DNS serves, shared by peer messages.  [`blob`] has
//! the items kept beside the log (commitments, manifests, pieces), and
//! [`bulk`] the messages and rules that move files between nodes.

#![deny(
    clippy::disallowed_macros,
    clippy::disallowed_methods,
    clippy::disallowed_types
)]

pub mod base;
pub mod bulk;
pub mod catchup;
pub mod clock;
pub mod codec;
pub mod compaction;
pub mod dedupe;
pub mod digest;
pub mod durable;
pub mod floor;
#[cfg(feature = "dns")]
pub mod dns;
pub mod frame;
pub mod hedging;
pub mod isr;
pub mod learner;
pub mod link;
pub mod log;
pub mod mac;
pub mod msg;
pub mod node;
pub mod params;
pub mod pending;
pub mod proposer;
pub mod recorder;
pub mod replay;
pub mod rng;
pub mod rtt;
pub mod blob;
pub mod session;
pub mod snapshot;
pub mod txt;
pub mod types;
