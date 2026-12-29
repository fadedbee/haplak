//! The parts of IMAP that do no IO and read no clock.
//!
//! - [`input`]: what a client has sent, a command at a time;
//! - [`names`]: mailbox names, in modified UTF-7, and LIST patterns;
//! - [`types`]: what a store says of mailboxes and messages;
//! - [`mime`]: ENVELOPE, BODYSTRUCTURE and the sections of a message;
//! - [`selected`]: the selected mailbox, as the client knows it;
//! - [`search`]: whether a message matches a SEARCH.

#![deny(
    clippy::disallowed_macros,
    clippy::disallowed_methods,
    clippy::disallowed_types
)]

pub mod input;
pub mod mime;
pub mod names;
pub mod search;
pub mod selected;
pub mod types;
