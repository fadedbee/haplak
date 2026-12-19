//! JMAP for mail servers: Core (RFC 8620), Mail (8621), WebSocket (8887) and Quotas (9425).
//!
//! [`core`] is pure: requests, result references, patches, filters, Email properties read
//! with mail-parser, and messages built from Email objects. [`server`] calls the methods,
//! through a [`Store`] the caller writes, and [`routes`] serves them with axum: the session,
//! the API, uploads and downloads, and push by EventSource and WebSocket.

pub mod core;
mod http;
pub mod server;

pub use crate::core::email::Meta;
pub use crate::core::error::{MethodError, SetError};
pub use crate::core::session::Limits;
pub use http::{Config, routes};
pub use server::{Changes, Identity, Kind, MailboxInfo, Problem, Quota, Refused, Server, Store, Submitted, Vacation};
