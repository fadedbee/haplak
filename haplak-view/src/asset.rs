//! Files compiled into the binary, served at fingerprinted names.
//!
//! `haplak_view::assets!()` embeds the crate's `assets/` directory as an
//! [`Assets`], served under `/assets/`; `haplak_view::asset!("app.css")` (in code
//! or a template) is `"/assets/app-<hash>.css"`, worked out while compiling,
//! and a name that isn't there fails the build.  haplak-view's own scripts are
//! served the same way, under `/haplak-view/`.
//!
//! The current fingerprint is cached for a year.  Another fingerprint, or
//! none, gets the file this node has, but `no-cache` (see
//! [`crate::pure::asset::REVALIDATE`]).  Text is sent compressed (brotli or
//! gzip, as `Accept-Encoding` allows), each made once per process, the first
//! time it is asked for, and only kept if smaller.

use crate::pure::asset::{Encoding, cache_control, choose, compressible, content_type, fingerprinted, hash_hex};
use axum::Router;
use axum::body::Bytes;
use axum::extract::Path;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use ring::digest;
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

/// Every fingerprinted path this process serves, by prefix: each [`Assets`] adds its own when
/// made (apps make theirs before serving, to build the router). What a joining page's tracked
/// scripts and stylesheets are checked against.
static SERVED: LazyLock<Mutex<HashMap<String, HashSet<String>>>> = LazyLock::new(Default::default);

/// Whether a page tracking `tracked` (its scripts' and stylesheets' URLs) on `host` was drawn by
/// another build (see [`crate::pure::asset::page_is_stale`]).
pub(crate) fn page_is_stale<'a>(tracked: impl IntoIterator<Item = &'a str>, host: Option<&str>) -> bool {
    let served = SERVED.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    crate::pure::asset::page_is_stale(tracked, host, &served)
}

/// A set of files, served under one prefix.  Keep it in a static, so each
/// file is compressed once per process however many routers serve it.
#[derive(Clone)]
pub struct Assets {
    prefix: &'static str,
    files: Arc<HashMap<String, Arc<File>>>,
}

struct File {
    href: String,
    hash: String,
    content_type: &'static str,
    body: &'static [u8],
    gzip: Variant,
    brotli: Variant,
}

/// A compressed body, made the first time it's asked for (`None` if it
/// wasn't smaller).
type Variant = OnceLock<Option<Bytes>>;

impl Assets {
    /// `files` (each a name such as `app.css` or `img/logo.png`, and its
    /// content) served under `prefix` (such as `/assets`).
    pub fn new(prefix: &'static str, files: &[(&'static str, &'static [u8])]) -> Assets {
        let files = files
            .iter()
            .map(|&(name, body)| {
                let hash = hash_hex(digest::digest(&digest::SHA256, body).as_ref());
                let href = format!("{prefix}/{}", fingerprinted(name, &hash));
                let file = File { href, hash, content_type: content_type(name), body, gzip: OnceLock::new(), brotli: OnceLock::new() };
                (name.to_string(), Arc::new(file))
            })
            .collect::<HashMap<String, Arc<File>>>();
        let mut served = SERVED.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        served.entry(prefix.to_string()).or_default().extend(files.values().map(|f| f.href.clone()));
        drop(served);
        Assets { prefix, files: Arc::new(files) }
    }

    /// Where pages link to `name`: its fingerprinted path.
    pub fn href(&self, name: &str) -> Option<&str> {
        self.files.get(name).map(|f| f.href.as_str())
    }

    /// The names it serves, sorted.
    pub fn names(&self) -> Vec<&str> {
        let mut names: Vec<&str> = self.files.keys().map(String::as_str).collect();
        names.sort();
        names
    }

    /// The route serving them; merge it into the app's router.
    pub fn router(&self) -> Router {
        let files = self.files.clone();
        Router::new().route(
            &format!("{}/{{*path}}", self.prefix),
            get(move |Path(path): Path<String>, headers: HeaderMap| serve(files.clone(), path, headers)),
        )
    }
}

async fn serve(files: Arc<HashMap<String, Arc<File>>>, path: String, headers: HeaderMap) -> Response {
    let (name, requested) = crate::pure::asset::unfingerprinted(&path);
    let Some(file) = files.get(&name).cloned() else { return StatusCode::NOT_FOUND.into_response() };
    let mut reply = Response::new(axum::body::Body::empty());
    let h = reply.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(file.content_type));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache_control(requested, &file.hash)));
    let mut body = Bytes::from_static(file.body);
    if compressible(file.content_type) {
        h.insert(header::VARY, HeaderValue::from_static("accept-encoding"));
        let accept = headers.get(header::ACCEPT_ENCODING).and_then(|v| v.to_str().ok());
        let enc = choose(accept, &[Encoding::Brotli, Encoding::Gzip]);
        if enc != Encoding::Identity {
            let f = file.clone();
            // Compressing the LiveView client at brotli's best takes a moment: off the reactor.
            let made = tokio::task::spawn_blocking(move || f.compressed(enc)).await.ok().flatten();
            if let Some(made) = made {
                reply.headers_mut().insert(header::CONTENT_ENCODING, HeaderValue::from_static(enc.token()));
                body = made;
            }
        }
    }
    *reply.body_mut() = body.into();
    reply
}

impl File {
    /// The body in `enc`, made the first time; `None` if it isn't smaller.
    fn compressed(&self, enc: Encoding) -> Option<Bytes> {
        let cell = match enc {
            Encoding::Gzip => &self.gzip,
            Encoding::Brotli => &self.brotli,
            Encoding::Identity => return None,
        };
        cell.get_or_init(|| {
            let made = if enc == Encoding::Gzip { gzip(self.body) } else { brotli(self.body) };
            (made.len() < self.body.len()).then(|| Bytes::from(made))
        })
        .clone()
    }
}

fn gzip(body: &[u8]) -> Vec<u8> {
    let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
    e.write_all(body).expect("writing to a Vec");
    e.finish().expect("writing to a Vec")
}

fn brotli(body: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let params = brotli::enc::BrotliEncoderParams { quality: 11, lgwin: 22, ..Default::default() };
    brotli::BrotliCompress(&mut &body[..], &mut out, &params).expect("writing to a Vec");
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn files_are_linked_by_their_content() {
        let a = Assets::new("/assets", &[("app.css", &b"body { margin: 0 }"[..]), ("img/logo.svg", &b"<svg/>"[..])]);
        let href = a.href("app.css").unwrap();
        assert!(href.starts_with("/assets/app-") && href.ends_with(".css") && href.len() == "/assets/app-.css".len() + 12, "{href}");
        assert_ne!(href, Assets::new("/assets", &[("app.css", &b"body { margin: 1px }"[..])]).href("app.css").unwrap());
        assert!(a.href("img/logo.svg").unwrap().starts_with("/assets/img/logo-"));
        assert_eq!(a.href("missing.css"), None);
        assert_eq!(a.names(), ["app.css", "img/logo.svg"]);
    }

    #[test]
    fn compressed_once_and_only_if_smaller() {
        static TEXT: &[u8] = &[b'a'; 4096];
        let a = Assets::new("/assets", &[("a.txt", TEXT), ("b.txt", &b"b"[..])]);
        let f = &a.files["a.txt"];
        let mut out = Vec::new();
        flate2::read::GzDecoder::new(&f.compressed(Encoding::Gzip).unwrap()[..]).read_to_end(&mut out).unwrap();
        assert_eq!(out, TEXT);
        let br = f.compressed(Encoding::Brotli).unwrap();
        assert_eq!(br.as_ptr(), f.compressed(Encoding::Brotli).unwrap().as_ptr(), "made once");
        let mut out = Vec::new();
        brotli::BrotliDecompress(&mut &br[..], &mut out).unwrap();
        assert_eq!(out, TEXT);
        assert_eq!(a.files["b.txt"].compressed(Encoding::Brotli), None, "a byte doesn't shrink");
    }
}
