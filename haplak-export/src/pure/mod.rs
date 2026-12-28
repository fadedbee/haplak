//! haplak-export's pure code: no IO, clocks or threads.
//!
//! * [`columns`]: a model as a table, and a row as cells;
//! * [`timefmt`]: times, read from each representation and written as SQL wants them;
//! * `sql` (with the `mariadb` or `postgres` feature): MariaDB and PostgreSQL statements;
//! * [`jsonl`]: the JSON Lines format;
//! * [`stop`]: which schema transactions stop a change export;
//! * [`order`]: the order an import writes models in.

#![deny(
    clippy::disallowed_macros,
    clippy::disallowed_methods,
    clippy::disallowed_types
)]

pub mod columns;
pub mod jsonl;
pub mod order;
#[cfg(any(feature = "mariadb", feature = "postgres"))]
pub mod sql;
pub mod stop;
pub mod timefmt;
