//! haplak-db's pure core: no IO, clocks or threads.
//!
//! * [`key`]: the order-preserving, self-delimiting key encoding;
//! * [`envelope`]: the transaction format written to the log;
//! * [`schema`]: the models and their secondary indexes;
//! * [`fields`]: descriptions of models' fields, and their fingerprints;
//! * [`store`]: what validation and apply need from storage, as traits;
//! * [`txn`]: a transaction on the submitting node (snapshot, own writes, read set);
//! * [`apply`]: the rules every node runs on every decided transaction;
//! * [`digest`]: the rolling digest and the full-state hash;
//! * [`dump`]: the dump format (snapshots, and the full-state hash);
//! * [`file`](mod@file): how much of a database file is free;
//! * [`memstore`]: an in-memory store, for tests and simulations;
//! * [`rowcodec`]: how a stored row is laid out as bytes.

pub mod apply;
pub mod digest;
pub mod dump;
pub mod envelope;
pub mod fields;
pub mod file;
pub mod key;
pub mod memstore;
pub mod rowcodec;
pub mod schema;
pub mod store;
pub mod txn;
