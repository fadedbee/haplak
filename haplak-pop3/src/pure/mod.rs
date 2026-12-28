//! The pure parts: what doesn't touch the network or the clock.

#![deny(
    clippy::disallowed_macros,
    clippy::disallowed_methods,
    clippy::disallowed_types
)]

/// Commands, as a client sends them.
pub mod command;
/// The messages of one session, numbered, and those marked to be deleted.
pub mod listing;
/// Replies, and messages sent with their lines dot-stuffed.
pub mod reply;
