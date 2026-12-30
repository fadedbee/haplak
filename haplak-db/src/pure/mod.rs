//! haplak-db's pure code: no IO, clocks or threads.
//!
//! * [`json`]: rows as JSON values, with 128-bit integers as strings;
//! * [`key`]: the order-preserving, self-delimiting key encoding;
//! * [`envelope`]: the transaction format written to the log;
//! * [`schema`]: the models and their secondary indexes;
//! * [`fields`]: descriptions of models' fields, and their fingerprints;
//! * [`time`]: the types of time a model can hold;
//! * `stamp`: filling in the times that are known only once a write is decided;
//! * [`deadline`]: which node runs a deadline that has passed, and its retries;
//! * [`store`]: what validation and apply need from storage, as traits;
//! * [`txn`]: a transaction on the submitting node (snapshot, own writes, read set);
//! * [`apply`]: the rules every node runs on every decided transaction;
//! * [`console`]: the data console's commands, typed keys and layout;
//! * [`query_rust`]: a query, as the `Tx` calls it stands for, for the console's `rust`;
//! * [`digest`]: the rolling digest and the full-state hash;
//! * [`dump`]: the dump format (snapshots, and the full-state hash);
//! * [`file`](mod@file): how much of a database file is free;
//! * [`memstore`]: an in-memory store, for tests and simulations;
//! * [`rowcodec`]: how a stored row is laid out as bytes;
//! * [`watched`]: what a watcher wants to hear of;
//! * [`upgrade`]: what would happen to the data if other code opened it.

#![deny(
    clippy::disallowed_macros,
    clippy::disallowed_methods,
    clippy::disallowed_types
)]

pub mod amount;
pub mod apply;
pub mod console;
pub mod deadline;
pub mod digest;
pub mod dump;
pub mod envelope;
pub mod fields;
pub mod file;
pub mod json;
pub mod key;
pub mod memstore;
pub mod query_rust;
pub mod rowcodec;
pub mod schema;
pub(crate) mod stamp;
pub mod store;
pub mod time;
pub mod txn;
pub mod upgrade;
pub mod watched;
