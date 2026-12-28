//! The creator's pure code: names, a starter's text renamed for a new app, the files for
//! deploying one, and whether an app's `pure` is pure. Reading and writing files is in `new.rs`, `deploy.rs` and
//! `check_pure.rs`, around it.

#![deny(
    clippy::disallowed_macros,
    clippy::disallowed_methods,
    clippy::disallowed_types
)]

pub mod names;
pub mod deb;
pub mod deploy;
pub mod package;
pub mod purity;
pub mod rename;
