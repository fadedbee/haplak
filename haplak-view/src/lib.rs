//! haplak-view: a Phoenix LiveView server in Rust, for the unmodified
//! LiveView JavaScript client.
//!
//! - **Pure code** ([`pure`]): the rendered tree and its diff, templates,
//!   channel messages, signed tokens, parameters, routes, forms and flash.
//! - **[`LiveView`]** and [`LiveContext`]: what an app implements, and what
//!   its callbacks act through.
//! - **[`Live`]**: serves the views with axum (the first HTTP render, the
//!   WebSocket, and the JavaScript client).
//! - **`testing`** (with the `testing` feature): a client that speaks the
//!   protocol, for tests.
//!
//! **Named routes** ([`routes!`]): each route is declared once, with a
//! name, and links, navigation and redirects call the function it
//! generates, so a renamed route or a missing argument is a build error:
//!
//! ```
//! mod paths {
//!     haplak_view::routes! {
//!         accounts = "/accounts",
//!         account = "/accounts/{number}",
//!         document = "/accounts/{number}/documents/{index}",
//!     }
//! }
//! assert_eq!(paths::ACCOUNT, "/accounts/{number}"); // for the router
//! assert_eq!(paths::account("00000007"), "/accounts/00000007");
//! assert_eq!(paths::document(7, 0), "/accounts/7/documents/0");
//! assert_eq!(paths::account("a b/c"), "/accounts/a%20b%2Fc", "each argument is percent-encoded");
//! ```
//!
//! A pattern haplak-view's router couldn't match is refused at build time:
//!
//! ```compile_fail
//! haplak_view::routes! { account = "accounts/{number}" }
//! ```
//!
//! ```compile_fail
//! haplak_view::routes! { account = "/accounts/{number}/{number}" }
//! ```
//!
//! ```compile_fail
//! haplak_view::routes! { account = "/accounts/n{number}" }
//! ```
//!
//! and so is a link with the wrong arguments:
//!
//! ```compile_fail
//! haplak_view::routes! { account = "/accounts/{number}" }
//! let _ = account();
//! ```
//!
//! Templates are HEEx-like files compiled by `#[derive(Template)]`.
//! Text comes from Fluent catalogues (`locales/`), rendered in each
//! viewer's locale and time zone ([`Lang`]).

// So `::haplak_view::...` in macro output works here too.
extern crate self as haplak_view;

pub mod asset;
pub mod component;
pub mod pure;
pub mod error;
pub mod live_view;
pub mod loading;
pub mod pages;
pub mod panic;
pub mod rate;
pub mod server;
pub mod session_cookie;
pub mod stream;
pub mod upload;
#[cfg(feature = "testing")]
pub mod testing;

pub use crate::asset::Assets;
pub use crate::error::{ErrorReporter, JournalReporter, MemoryReporter, Panic, Report};
pub use crate::pure::flash::Flash;
pub use crate::pure::form::{Form, Forms};
pub use crate::pure::i18n::{Catalogue, I18n, Lang, WholeNumber, CATALOGUE};
pub use jiff::Timestamp;
pub use jiff::tz::TimeZone;
pub use haplak_message::{Arg, Currency, Message, Money};
pub use crate::component::{LiveComponent, live_component};
pub use crate::loading::{AsyncDone, AsyncResult};
pub use crate::pure::external::External;
pub use crate::pure::js::{self, Js, Myself};
pub use crate::pure::slot::Slot;
pub use crate::stream::Stream;
pub use crate::pure::html::{Attrs, AttrValue, Safe, ToDynamic, escape, text_of, unescape};
pub use crate::pure::params::{Params, encode, encode_segment};
pub use crate::pure::rate::{Network, Rate, Who};
pub use crate::rate::{Limits, RateLimit};
pub use crate::pure::rendered::{Comprehension, Dynamic, Rendered};
pub use crate::pure::template::{FlashGroup, FormElement, FormProblem, FocusWrap, Input, Navigate, Patch, Portal, RenderContext, Template, TextTemplate};
pub use crate::pure::leave::Leave;
pub use crate::pure::rehome::Rehome;
pub use crate::pure::sockets::SocketLimits;
pub use crate::pages::OpenPages;
#[doc(hidden)]
pub use crate::live_view::Follow;
pub use crate::live_view::{Gone, LiveContext, LiveView, Mailbox, Nav, Refusal, Session};
pub use crate::pure::animate::Highlight;
pub use crate::server::{csrf_valid, ClientAddr, ClientListener, LIMITED_CLASS, LIVEVIEW_VERSION, LOCALE_KEY, Live, LiveSession, OnMount, PHOENIX_VERSION, Page, RECONNECTING_CLASS, SERVED_BY_CLASS, UPDATED_CLASS, ZONE_KEY, client_addr, default_layout, request_lang, WAITING_CLASS};
pub use crate::session_cookie::{ISSUED_KEY, SessionCookie};
pub use crate::pure::upload::{Entry, EntryMeta, EntryState, UploadConfig};
pub use crate::upload::{LiveFileInput, LiveImgPreview, MakeWriter, TempFiles, TempUpload, UploadChanged, UploadRef, UploadWriter};
#[doc(hidden)]
pub use crate::pure::props::{Given, GlobalAttrs, TakesAttrs};
pub use haplak_view_macros::{Component, FormData, Template, TextTemplate, asset, assets, catalogue, msg, routes};

/// For `async fn` in [`LiveView`] implementations: `#[haplak_view::async_trait]`.
pub use async_trait::async_trait;
