//! Protocol timing parameters, shared by the node config file, the `node`
//! subcommand's arguments and the `sim` subcommand's arguments.

use serde::{Deserialize, Serialize};

pub const DEFAULT_TICK_MS: u64 = 5;
pub const DEFAULT_RETRY_MS: u64 = 50;
pub const DEFAULT_HEARTBEAT_MS: u64 = 10_000;
pub const DEFAULT_HEDGE_DELAY_MS: u64 = 100;
pub const DEFAULT_FETCH_BATCH: u64 = 64;
pub const DEFAULT_FLOOR_MARGIN_MS: u64 = 1_000;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "cli", derive(clap::Args))]
#[serde(default, deny_unknown_fields)]
pub struct Timing {
    /// Interval between protocol ticks (retries, heartbeats and hedging checks), in ms.
    #[cfg_attr(feature = "cli", arg(long, default_value_t = DEFAULT_TICK_MS))]
    pub tick_ms: u64,
    /// Retransmit unanswered record requests after this many ms.
    #[cfg_attr(feature = "cli", arg(long, default_value_t = DEFAULT_RETRY_MS))]
    pub retry_ms: u64,
    /// A status heartbeat goes to a peer that has been sent nothing else for
    /// this many ms (and to every peer on starting).  It keeps an idle peer
    /// counting this node as functioning, and lets a peer that missed the
    /// last decision catch up.
    ///
    /// Lower it for faster liveness on an idle cluster: DNS counts a node
    /// as functioning for 2.5 times this by default.
    #[cfg_attr(feature = "cli", arg(long, default_value_t = DEFAULT_HEARTBEAT_MS))]
    pub heartbeat_ms: u64,
    /// Base hedging delay: the proposer at rank r after the leader activates after r times this, in ms.
    #[cfg_attr(feature = "cli", arg(long, default_value_t = DEFAULT_HEDGE_DELAY_MS))]
    pub hedge_delay_ms: u64,
    /// Maximum number of log entries returned by one fetch.
    #[cfg_attr(feature = "cli", arg(long, default_value_t = DEFAULT_FETCH_BATCH))]
    pub fetch_batch: u64,
    /// Scale the hedging delay with the measured round-trip time (4 times it,
    /// between a tenth of hedge_delay_ms and hedge_delay_ms), instead of
    /// always using hedge_delay_ms.
    #[cfg_attr(feature = "cli", arg(long, default_value_t = true, action = clap::ArgAction::Set))]
    pub adaptive_hedging: bool,
    /// How far below cluster time this node's floor promises are, in ms (see
    /// `core::floor`): proposals stamped longer ago than this go unrecorded,
    /// so it must comfortably exceed the time a slot takes to decide, and
    /// agreed time lags cluster time by about this much.  0 switches floor
    /// promises, and agreed time while idle, off.
    #[cfg_attr(feature = "cli", arg(long, default_value_t = DEFAULT_FLOOR_MARGIN_MS))]
    pub floor_margin_ms: u64,
}

impl Default for Timing {
    fn default() -> Self {
        Timing {
            tick_ms: DEFAULT_TICK_MS,
            retry_ms: DEFAULT_RETRY_MS,
            heartbeat_ms: DEFAULT_HEARTBEAT_MS,
            hedge_delay_ms: DEFAULT_HEDGE_DELAY_MS,
            fetch_batch: DEFAULT_FETCH_BATCH,
            adaptive_hedging: true,
            floor_margin_ms: DEFAULT_FLOOR_MARGIN_MS,
        }
    }
}
