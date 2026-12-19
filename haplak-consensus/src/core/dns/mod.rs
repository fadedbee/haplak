//! Pure DNS code (the `dns` feature): no IO, no clocks, no threads.
//!
//! [`wire`] parses and encodes DNS messages; [`zone`] decides the answer to
//! every query, given a [`zone::View`] of the cluster supplied by the caller;
//! [`records`] holds those an application adds.

pub mod records;
pub mod wire;
pub mod zone;
