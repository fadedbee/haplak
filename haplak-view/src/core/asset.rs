//! Assets' names, types and encodings.
//!
//! An asset `app.css` is linked as `app-<hash>.css`, the hash being the
//! first 12 hex digits of its SHA-256, so it can be cached for a year and a
//! new release is fetched afresh.  The `assets!` and `asset!` macros name
//! files the same way (they can't use this crate, so they repeat
//! [`fingerprinted`]; the apps' tests check the two agree).

use std::collections::{HashMap, HashSet};

/// How many hex digits of the SHA-256 a fingerprint keeps.
pub const HASH_LEN: usize = 12;

/// For a request naming the current fingerprint.
pub const IMMUTABLE: &str = "public, max-age=31536000, immutable";
/// For a request naming another fingerprint, or none: during a rolling
/// upgrade a page from a newer node may ask an older one, which serves what it
/// has, but nobody may keep it.
pub const REVALIDATE: &str = "no-cache";

/// The fingerprint of a SHA-256 digest.
pub fn hash_hex(digest: &[u8]) -> String {
    digest[..HASH_LEN / 2].iter().map(|b| format!("{b:02x}")).collect()
}

/// `app.css` as `app-<hash>.css`, `img/x.min.js` as `img/x.min-<hash>.js`,
/// and `LICENSE` as `LICENSE-<hash>`.
pub fn fingerprinted(name: &str, hash: &str) -> String {
    let (dir, file) = split_dir(name);
    match file.rfind('.') {
        Some(i) if i > 0 => format!("{dir}{}-{hash}{}", &file[..i], &file[i..]),
        _ => format!("{dir}{file}-{hash}"),
    }
}

/// The name a request asks for, and the fingerprint it carries, if any:
/// `app-<hash>.css` is `("app.css", Some(hash))`, and `app.css` is
/// `("app.css", None)`.
pub fn unfingerprinted(requested: &str) -> (String, Option<&str>) {
    let (dir, file) = split_dir(requested);
    let (stem, ext) = match file.rfind('.') {
        Some(i) if i > 0 => (&file[..i], &file[i..]),
        _ => (file, ""),
    };
    if stem.len() > HASH_LEN + 1 {
        let (base, tail) = stem.split_at(stem.len() - HASH_LEN - 1);
        let hash = &tail[1..];
        if tail.starts_with('-') && hash.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
            return (format!("{dir}{base}{ext}"), Some(hash));
        }
    }
    (requested.to_string(), None)
}

fn split_dir(name: &str) -> (&str, &str) {
    match name.rfind('/') {
        Some(i) => name.split_at(i + 1),
        None => ("", name),
    }
}

/// How long a reply may be kept: a year for the current fingerprint,
/// otherwise not at all.
pub fn cache_control(requested: Option<&str>, current: &str) -> &'static str {
    if requested == Some(current) { IMMUTABLE } else { REVALIDATE }
}

/// The `Content-Type` for a name, by its extension.
pub fn content_type(name: &str) -> &'static str {
    let ext = split_dir(name).1.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "json" | "map" => "application/json",
        "webmanifest" => "application/manifest+json",
        "html" | "htm" => "text/html; charset=utf-8",
        "txt" | "md" => "text/plain; charset=utf-8",
        "xml" => "application/xml",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "wasm" => "application/wasm",
        "pdf" => "application/pdf",
        _ => "application/octet-stream",
    }
}

/// Whether compressing a type is worth trying (images other than SVG, and
/// WOFF fonts, are compressed already).
pub fn compressible(content_type: &str) -> bool {
    content_type.starts_with("text/")
        || ["application/json", "application/manifest+json", "application/xml", "application/wasm", "image/svg+xml", "image/x-icon", "font/ttf", "font/otf"]
            .iter()
            .any(|t| content_type.starts_with(t))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Encoding {
    Identity,
    Gzip,
    Brotli,
}

impl Encoding {
    /// Its `Content-Encoding` token.
    pub fn token(self) -> &'static str {
        match self {
            Encoding::Identity => "identity",
            Encoding::Gzip => "gzip",
            Encoding::Brotli => "br",
        }
    }
}

/// Which of `offered` to send, by `Accept-Encoding`: the one with the
/// highest quality, brotli before gzip on a tie, and identity when neither
/// is accepted (or there's no header).
pub fn choose(accept_encoding: Option<&str>, offered: &[Encoding]) -> Encoding {
    let Some(accept) = accept_encoding else { return Encoding::Identity };
    let mut explicit: Vec<(String, f32)> = Vec::new();
    for item in accept.split(',') {
        let mut parts = item.split(';');
        let name = parts.next().unwrap_or("").trim().to_ascii_lowercase();
        if name.is_empty() {
            continue;
        }
        let q = parts
            .filter_map(|p| p.trim().strip_prefix("q=").or_else(|| p.trim().strip_prefix("Q=")))
            .find_map(|v| v.trim().parse::<f32>().ok())
            .unwrap_or(1.0);
        explicit.push((name, q));
    }
    let quality = |enc: Encoding| {
        let q = |n: &str| explicit.iter().find(|(e, _)| e == n).map(|(_, q)| *q);
        q(enc.token()).or_else(|| if enc == Encoding::Gzip { q("x-gzip") } else { None }).or_else(|| q("*")).unwrap_or(0.0)
    };
    let mut best = (Encoding::Identity, 0.0);
    for enc in [Encoding::Brotli, Encoding::Gzip] {
        let q = quality(enc);
        if offered.contains(&enc) && q > 0.0 && q > best.1 {
            best = (enc, q);
        }
    }
    best.0
}

/// Whether a page was drawn by another build: one of the scripts and stylesheets it tracks
/// (`tracked`, as the browser resolved them: `http://host/assets/app-<hash>.css`) is on this
/// node's `host` (or names none), under a prefix this node serves assets at, but isn't a path
/// served there now (`served`: each prefix, and its current fingerprinted paths). Files
/// elsewhere (another host, or a path no prefix covers) say nothing.
pub fn page_is_stale<'a>(tracked: impl IntoIterator<Item = &'a str>, host: Option<&str>, served: &HashMap<String, HashSet<String>>) -> bool {
    tracked.into_iter().any(|url| {
        let rest = match url.split_once("://") {
            Some((_, rest)) => rest,
            None => url.strip_prefix("//").unwrap_or(url),
        };
        let path = if url.starts_with('/') && !url.starts_with("//") {
            url
        } else {
            let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
            if host.is_some_and(|h| !h.eq_ignore_ascii_case(authority)) {
                return false;
            }
            path
        };
        let path = &path[..path.find(['?', '#']).unwrap_or(path.len())];
        served.iter().any(|(prefix, paths)| path.strip_prefix(prefix.as_str()).is_some_and(|p| p.starts_with('/')) && !paths.contains(path))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use Encoding::*;

    #[test]
    fn a_page_is_stale_when_its_files_are_not_this_builds() {
        let served: HashMap<String, HashSet<String>> = [
            ("/assets".to_string(), HashSet::from(["/assets/app-0123456789ab.css".to_string()])),
            ("/haplak-view".to_string(), HashSet::from(["/haplak-view/app-aaaaaaaaaaaa.js".to_string()])),
        ]
        .into();
        let host = Some("mail.example.com");
        let stale = |urls: &[&str]| page_is_stale(urls.iter().copied(), host, &served);
        // This build's files, however the browser wrote them.
        assert!(!stale(&["http://mail.example.com/assets/app-0123456789ab.css", "https://mail.example.com/haplak-view/app-aaaaaaaaaaaa.js?x=1"]));
        assert!(!stale(&["/assets/app-0123456789ab.css", "//mail.example.com/haplak-view/app-aaaaaaaaaaaa.js#top"]));
        assert!(!stale(&[]));
        // Another build's: a fingerprint this node doesn't serve, or a file it no longer has.
        assert!(stale(&["http://mail.example.com/assets/app-ffffffffffff.css"]));
        assert!(stale(&["http://mail.example.com/assets/app-0123456789ab.css", "http://mail.example.com/haplak-view/gone-aaaaaaaaaaaa.js"]));
        assert!(stale(&["/haplak-view/app-bbbbbbbbbbbb.js"]));
        // Files that aren't this node's to judge: another host, or no prefix covering them.
        assert!(!stale(&["https://cdn.example.net/assets/app-ffffffffffff.css"]));
        assert!(!stale(&["http://mail.example.com/vendor/x.js", "http://mail.example.com/assetsx/app.css"]));
        // No Host known: the path alone decides.
        assert!(page_is_stale(["http://anywhere/assets/app-ffffffffffff.css"], None, &served));
    }

    const H: &str = "0123456789ab";

    #[test]
    fn names_carry_their_fingerprint_before_the_extension() {
        assert_eq!(fingerprinted("app.css", H), "app-0123456789ab.css");
        assert_eq!(fingerprinted("phoenix.min.js", H), "phoenix.min-0123456789ab.js");
        assert_eq!(fingerprinted("img/logo.png", H), "img/logo-0123456789ab.png");
        assert_eq!(fingerprinted("LICENSE", H), "LICENSE-0123456789ab");
        assert_eq!(fingerprinted(".well/x", H), ".well/x-0123456789ab");
        for name in ["app.css", "phoenix.min.js", "img/logo.png", "LICENSE", "a.b/c"] {
            assert_eq!(unfingerprinted(&fingerprinted(name, H)), (name.to_string(), Some(H)), "{name}");
            assert_eq!(unfingerprinted(name), (name.to_string(), None), "{name}");
        }
        // Not a fingerprint: the wrong length, not lowercase hex, no dash.
        for name in ["app-0123456789a.css", "app-0123456789AB.css", "app-0123456789xy.css", "app00123456789ab.css", "-0123456789ab.css"] {
            assert_eq!(unfingerprinted(name).1, None, "{name}");
        }
        assert_eq!(hash_hex(&[0xde, 0xad, 0xbe, 0xef, 0, 1, 2, 3]), "deadbeef0001");
    }

    #[test]
    fn only_the_current_fingerprint_is_kept() {
        assert_eq!(cache_control(Some(H), H), IMMUTABLE);
        assert_eq!(cache_control(Some("ffffffffffff"), H), REVALIDATE);
        assert_eq!(cache_control(None, H), REVALIDATE);
    }

    #[test]
    fn types_by_extension() {
        assert_eq!(content_type("app.css"), "text/css; charset=utf-8");
        assert_eq!(content_type("x/APP.JS"), "text/javascript; charset=utf-8");
        assert_eq!(content_type("logo.svg"), "image/svg+xml");
        assert_eq!(content_type("README"), "application/octet-stream");
        assert!(compressible(content_type("a.css")) && compressible(content_type("a.svg")) && compressible(content_type("a.js")));
        assert!(!compressible(content_type("a.png")) && !compressible(content_type("a.woff2")) && !compressible(content_type("a")));
    }

    #[test]
    fn the_best_accepted_encoding() {
        let both = [Brotli, Gzip];
        assert_eq!(choose(None, &both), Identity);
        assert_eq!(choose(Some("gzip, deflate, br, zstd"), &both), Brotli);
        assert_eq!(choose(Some("gzip"), &both), Gzip);
        assert_eq!(choose(Some("x-gzip"), &both), Gzip);
        assert_eq!(choose(Some("br;q=0.5, gzip;q=0.8"), &both), Gzip);
        assert_eq!(choose(Some("br;q=0, *"), &both), Gzip);
        assert_eq!(choose(Some("*;q=0"), &both), Identity);
        assert_eq!(choose(Some("*"), &both), Brotli);
        assert_eq!(choose(Some("identity"), &both), Identity);
        assert_eq!(choose(Some("br"), &[Gzip]), Identity);
        assert_eq!(choose(Some(" BR ; q=1 "), &both), Brotli);
    }
}
