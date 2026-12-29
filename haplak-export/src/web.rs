//! An admin download: `GET /admin/export`, streaming an export of the running database, behind
//! a check the app supplies (the crate decides nothing about users).
//!
//! ```ignore
//! let guard: Guard = Arc::new(|parts| require_admin(parts));
//! let router = app_router.merge(haplak_export::web::router(db.clone(), guard));
//! ```
//!
//! Query parameters: `format` (`json`, `mariadb` or `postgres`), `models` (comma-separated),
//! `since` (a change export), `gzip` (`true` for a `.gz` file; by default the response is
//! compressed in transit when the browser accepts it). Fields marked `#[export(skip)]` or
//! `#[secret]`, and blobs, never leave the cluster this way: `backup` is refused (use the
//! `export` subcommand on a node).

use crate::{Error, ExportOptions, Format};
use axum::body::{Body, Bytes};
use axum::extract::{Query, Request, State};
use axum::http::request::Parts;
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use haplak_db::Database;
use serde::Deserialize;
use std::io::Write;
use std::sync::Arc;

/// Where the download is served.
pub const PATH: &str = "/admin/export";

/// The app's check: `Ok(())` to allow, or the response to send instead (a redirect to log in,
/// say, or 403).
pub type Guard = Arc<dyn Fn(&Parts) -> Result<(), Response> + Send + Sync>;

#[derive(Clone)]
struct Download {
    db: Arc<Database>,
    guard: Guard,
}

#[derive(Debug, Default, Deserialize)]
struct Params {
    format: Option<Format>,
    models: Option<String>,
    since: Option<u64>,
    backup: Option<bool>,
    gzip: Option<bool>,
}

/// The route, to merge into the app's router.
pub fn router(db: Arc<Database>, guard: Guard) -> Router {
    Router::new().route(PATH, get(download)).with_state(Download { db, guard })
}

/// Sends what it is given in chunks through a channel (a blocking export feeding an async
/// response body).
struct ChannelWriter {
    tx: tokio::sync::mpsc::Sender<Result<Bytes, String>>,
    buf: Vec<u8>,
}

impl Write for ChannelWriter {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        self.buf.extend_from_slice(data);
        if self.buf.len() >= 64 * 1024 {
            self.flush()?;
        }
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        if !self.buf.is_empty() {
            let chunk = Bytes::from(std::mem::take(&mut self.buf));
            self.tx.blocking_send(Ok(chunk)).map_err(|_| std::io::Error::new(std::io::ErrorKind::BrokenPipe, "the download was abandoned"))?;
        }
        Ok(())
    }
}

fn text(status: StatusCode, msg: String) -> Response {
    (status, [(header::CONTENT_TYPE, "text/plain; charset=utf-8")], msg).into_response()
}

async fn download(State(d): State<Download>, req: Request) -> Response {
    let (parts, _) = req.into_parts();
    if let Err(refused) = (d.guard)(&parts) {
        return refused;
    }
    let params: Params = match Query::try_from_uri(&parts.uri) {
        Ok(Query(p)) => p,
        Err(e) => return text(StatusCode::BAD_REQUEST, e.to_string()),
    };
    if params.backup == Some(true) {
        return text(StatusCode::FORBIDDEN, "a backup never leaves the cluster over HTTP: run the export subcommand with --backup on a node".into());
    }
    let format = params.format.unwrap_or(crate::cli_default_format());
    let mut opts = ExportOptions::new(format);
    opts.models = params.models.as_deref().map(|m| m.split(',').filter(|s| !s.is_empty()).map(str::to_string).collect()).unwrap_or_default();
    let accepts_gzip = parts.headers.get(header::ACCEPT_ENCODING).and_then(|v| v.to_str().ok()).is_some_and(|v| v.contains("gzip"));
    // An explicit `gzip=true` downloads a .gz file; otherwise compress in transit if accepted.
    let (gzip, in_transit) = match params.gzip {
        Some(true) => (true, false),
        Some(false) => (false, false),
        None => (accepts_gzip, accepts_gzip),
    };
    let cluster = d.db.node().status().snapshot().cluster;
    let since = params.since;
    let (tx, mut rx) = tokio::sync::mpsc::channel::<Result<Bytes, String>>(16);
    let db = d.db.clone();
    tokio::task::spawn_blocking(move || {
        let mut w = ChannelWriter { tx: tx.clone(), buf: Vec::new() };
        let run = |out: &mut dyn Write| -> Result<(), Error> {
            match since {
                None => crate::snapshot(&db, &opts, out).map(|_| ()),
                Some(s) => crate::changes(&db, s, &opts, out).map(|_| ()),
            }
        };
        let r = if gzip {
            let mut gz = flate2::write::GzEncoder::new(&mut w, flate2::Compression::default());
            run(&mut gz).and_then(|()| gz.finish().map(|_| ()).map_err(Error::from))
        } else {
            run(&mut w)
        };
        let r = r.and_then(|()| w.flush().map_err(Error::from));
        if let Err(e) = r {
            let _ = tx.blocking_send(Err(e.to_string()));
        }
    });
    // An error before anything was written becomes the response; after, it ends the body.
    let first = match rx.recv().await {
        None => Bytes::new(),
        Some(Err(e)) => return text(StatusCode::CONFLICT, e),
        Some(Ok(b)) => b,
    };
    let rest = futures_util::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|r| (r.map_err(std::io::Error::other), rx))
    });
    let body = Body::from_stream(futures_util::StreamExt::chain(futures_util::stream::once(async move { Ok::<Bytes, std::io::Error>(first) }), rest));
    let what = since.map_or("snapshot".to_string(), |s| format!("changes-from-{s}"));
    let mut name = format!("{cluster}-{what}.{}", format.extension());
    let mut content_type = format.media_type();
    if gzip && !in_transit {
        name.push_str(".gz");
        content_type = "application/gzip";
    }
    let mut res = Response::new(body);
    let h = res.headers_mut();
    h.insert(header::CONTENT_TYPE, content_type.parse().expect("a media type"));
    h.insert(header::CACHE_CONTROL, "no-store".parse().expect("a header value"));
    if let Ok(v) = format!("attachment; filename=\"{}\"", name.replace('"', "")).parse() {
        h.insert(header::CONTENT_DISPOSITION, v);
    }
    if in_transit {
        h.insert(header::CONTENT_ENCODING, "gzip".parse().expect("a header value"));
    }
    res
}
