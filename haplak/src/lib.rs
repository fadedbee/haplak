//! Haplak (**H**ighly **A**vailable, **P**ragmatic **L**ive **A**pp **K**it): fault-tolerant
//! web apps in one Rust binary. Live pages, a replicated database and consensus run in every
//! node of a cluster, and the app keeps serving while a minority of its machines are down.
//!
//! An app depends on this crate alone. It re-exports the framework's parts:
//!
//! | Path | What | Feature |
//! |---|---|---|
//! | [`view`] | live pages, templates, messages (haplak-view) | always |
//! | [`db`] | the replicated database (haplak-db) | always |
//! | [`consensus`] | the replicated log (QuePaxa) | always |
//! | `auth` | users, logging in, account and admin pages (haplak-auth) | `auth` (default) |
//! | `mail` | email, sent once by one node (haplak-mail) | `mail` (default) |
//! | `export` | SQL and JSON exports (haplak-export) | `export` |
//! | `tls` | HTTPS, with certificates from ACME (haplak-tls) | `tls` |
//!
//! The macros are here too, so an app's code names one crate: `#[haplak::model(..)]`,
//! `#[derive(haplak::Template)]`, `haplak::msg!`, `haplak::catalogue!` and the rest. What
//! nearly every file of an app uses is in [`prelude`].

// So `::haplak::...` paths work inside this crate too.
extern crate self as haplak;

/// With the `mimalloc` feature, every app's allocator: musl's own (in the static builds
/// `haplak package` makes) is slow when many threads allocate at once.
#[cfg(feature = "mimalloc")]
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

mod app;
mod cli;
pub mod config;
pub mod pure;
pub mod metrics;
mod serving;
#[cfg(feature = "auth")]
pub mod data;
#[cfg(feature = "auth")]
pub mod status;
mod tcp;
#[cfg(feature = "testing")]
pub mod testing;
pub mod up;
mod watching;

pub use crate::app::{App, Context, Error, Result, Running, STOP_GRACE, Settings};
pub use crate::pure::security::Security;
pub use crate::tcp::TcpLimits;
pub use crate::watching::{HasDb, WatchDb};

/// haplak's own messages (the status and data pages'), from `locales/` (every key starts `haplak-`).
pub const CATALOGUE: haplak_view::Catalogue = haplak_view::catalogue!();
pub use crate::config::Config;

/// The web framework the pages are served with, for an app's routes and responses.
pub use axum;
/// The command-line parser, for an app's own settings (see [`App::settings`]):
/// `use haplak::clap;`, then `#[derive(clap::Args)]`.
pub use clap;
pub use haplak_db as db;
pub use haplak_config as cluster_config;
pub use haplak_consensus as consensus;
pub use haplak_view as view;

#[cfg(feature = "auth")]
pub use haplak_auth as auth;
#[cfg(feature = "export")]
pub use haplak_export as export;
#[cfg(feature = "mail")]
pub use haplak_mail as mail;
#[cfg(feature = "tls")]
pub use haplak_tls as tls;
/// TLS for a protocol of the app's own (see [`Context::serve_tcp`]).
#[cfg(feature = "tls")]
pub use tokio_rustls;

/// `#[haplak::model(table_id = .., version = ..)]`: makes a struct a database model (see
/// [`db::model`]).
pub use haplak_db::{db_view, embedded, model};
pub use haplak_view::{Component, FormData, Template, TextTemplate, asset, assets, async_trait, catalogue, msg, routes};

/// What nearly every file of an app uses: `use haplak::prelude::*;`.
pub mod prelude {
    pub use haplak_db::{AgreedTime, Blob, ClusterTime, Database, Freshness, Id, Model, Ref, Tx, refused};
    pub use haplak_view::{AsyncDone, AsyncResult, Attrs, LiveComponent, LiveContext, LiveView, Params, Refusal, Rendered, Slot, Stream, Template, async_trait, js, msg};

    pub use crate::{HasDb, WatchDb};

    #[cfg(feature = "auth")]
    pub use haplak_auth::{HasAuth, User};
}
