//! The pure half of a small HTTPS client for ACME: URLs, requests, and
//! parsing a whole response (each request uses its own connection, closed
//! by the server after the response, so the response is simply everything
//! read).

/// Largest response accepted, in bytes.
pub const MAX_RESPONSE: usize = 1 << 20;

/// An `https://` URL, split up.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Url {
    /// As written (without brackets for IPv6).
    pub host: String,
    pub port: u16,
    /// Path and query, starting `/`.
    pub path: String,
}

impl Url {
    pub fn parse(url: &str) -> Result<Url, String> {
        let rest = url.strip_prefix("https://").ok_or_else(|| format!("not an https URL: {url}"))?;
        let (authority, path) = rest.find(['/', '?']).map_or((rest, "/"), |i| (&rest[..i], &rest[i..]));
        let path = if path.starts_with('?') { format!("/{path}") } else { path.to_string() };
        let path = path.split('#').next().unwrap_or("/").to_string();
        if authority.contains('@') {
            return Err(format!("credentials in a URL are not supported: {url}"));
        }
        let (host, port) = if let Some(v6) = authority.strip_prefix('[') {
            let (h, after) = v6.split_once(']').ok_or_else(|| format!("bad IPv6 host in {url}"))?;
            (h, after.strip_prefix(':'))
        } else {
            match authority.rsplit_once(':') {
                Some((h, p)) => (h, Some(p)),
                None => (authority, None),
            }
        };
        let port = match port {
            Some(p) => p.parse().map_err(|_| format!("bad port in {url}"))?,
            None => 443,
        };
        if host.is_empty() {
            return Err(format!("no host in {url}"));
        }
        Ok(Url { host: host.to_string(), port, path })
    }

    /// The Host header's value.
    fn authority(&self) -> String {
        let host = if self.host.contains(':') { format!("[{}]", self.host) } else { self.host.clone() };
        if self.port == 443 { host } else { format!("{host}:{}", self.port) }
    }
}

/// A request's bytes.  `body` goes with a Content-Length (also when empty,
/// for POST).
pub fn request(method: &str, url: &Url, headers: &[(&str, &str)], body: &[u8]) -> Vec<u8> {
    let mut out = format!("{method} {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: haplak-tls/{}\r\nConnection: close\r\n", url.path, url.authority(), env!("CARGO_PKG_VERSION"));
    for (k, v) in headers {
        out.push_str(&format!("{k}: {v}\r\n"));
    }
    if method == "POST" || !body.is_empty() {
        out.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    out.push_str("\r\n");
    let mut bytes = out.into_bytes();
    bytes.extend_from_slice(body);
    bytes
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    /// Names lower-cased.
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Response {
    /// The first header called `name` (any case).
    pub fn header(&self, name: &str) -> Option<&str> {
        let name = name.to_ascii_lowercase();
        self.headers.iter().find(|(k, _)| *k == name).map(|(_, v)| v.as_str())
    }

    /// Retry-After as seconds, when given as a number of seconds or as an
    /// HTTP date (needs `now`, in unix seconds).
    pub fn retry_after(&self, now: i64) -> Option<u64> {
        let v = self.header("retry-after")?.trim();
        if let Ok(secs) = v.parse::<u64>() {
            return Some(secs);
        }
        http_date(v).map(|t| (t - now).max(0) as u64)
    }
}

/// An IMF-fixdate (`Sun, 06 Nov 1994 08:49:37 GMT`) as unix seconds.
fn http_date(s: &str) -> Option<i64> {
    let parts: Vec<&str> = s.split([' ', ':']).filter(|p| !p.is_empty()).collect();
    let [_, day, month, year, h, m, sec, "GMT"] = parts.as_slice() else { return None };
    let month = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"].iter().position(|x| x == month)? as i64 + 1;
    super::der::unix_time(year.parse().ok()?, month, day.parse().ok()?, h.parse().ok()?, m.parse().ok()?, sec.parse().ok()?).ok()
}

/// Parses a whole response: status line, headers, and a body delimited by
/// Content-Length, by chunked encoding, or by the end of the connection
/// (none at all for a response to `HEAD`).
pub fn parse_response(bytes: &[u8], to_head: bool) -> Result<Response, String> {
    let end = bytes.windows(4).position(|w| w == b"\r\n\r\n").ok_or("incomplete response head")?;
    let head = std::str::from_utf8(&bytes[..end]).map_err(|_| "response head is not UTF-8")?;
    let mut lines = head.split("\r\n");
    let status_line = lines.next().unwrap_or_default();
    let mut parts = status_line.splitn(3, ' ');
    let (Some(version), Some(code)) = (parts.next(), parts.next()) else { return Err(format!("bad status line {status_line:?}")) };
    if !version.starts_with("HTTP/1.") {
        return Err(format!("bad status line {status_line:?}"));
    }
    let status: u16 = code.parse().map_err(|_| format!("bad status line {status_line:?}"))?;
    let mut headers = Vec::new();
    for line in lines {
        let (k, v) = line.split_once(':').ok_or_else(|| format!("bad header line {line:?}"))?;
        headers.push((k.trim().to_ascii_lowercase(), v.trim().to_string()));
    }
    let mut r = Response { status, headers, body: Vec::new() };
    let rest = &bytes[end + 4..];
    r.body = if to_head {
        Vec::new()
    } else if r.header("transfer-encoding").is_some_and(|t| t.to_ascii_lowercase().contains("chunked")) {
        dechunk(rest)?
    } else if let Some(len) = r.header("content-length") {
        let len: usize = len.parse().map_err(|_| "bad Content-Length")?;
        rest.get(..len).ok_or("response body truncated")?.to_vec()
    } else {
        rest.to_vec()
    };
    Ok(r)
}

fn dechunk(mut b: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    loop {
        let eol = b.windows(2).position(|w| w == b"\r\n").ok_or("chunked body truncated")?;
        let size = std::str::from_utf8(&b[..eol]).ok().and_then(|s| usize::from_str_radix(s.split(';').next()?.trim(), 16).ok()).ok_or("bad chunk size")?;
        b = &b[eol + 2..];
        if size == 0 {
            return Ok(out);
        }
        if b.len() < size + 2 || out.len() + size > MAX_RESPONSE {
            return Err("chunked body truncated or too large".into());
        }
        out.extend_from_slice(&b[..size]);
        b = &b[size + 2..];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls() {
        assert_eq!(Url::parse("https://acme-v02.api.letsencrypt.org/directory").unwrap(), Url { host: "acme-v02.api.letsencrypt.org".into(), port: 443, path: "/directory".into() });
        assert_eq!(Url::parse("https://127.0.0.1:14000/dir").unwrap(), Url { host: "127.0.0.1".into(), port: 14000, path: "/dir".into() });
        assert_eq!(Url::parse("https://[::1]:14000").unwrap(), Url { host: "::1".into(), port: 14000, path: "/".into() });
        assert_eq!(Url::parse("https://x?y=1#frag").unwrap().path, "/?y=1");
        for bad in ["http://x/", "https://:1/", "https://u@x/", "https://x:port/"] {
            assert!(Url::parse(bad).is_err(), "{bad}");
        }
        let req = String::from_utf8(request("POST", &Url::parse("https://[::1]:14000/a").unwrap(), &[("Content-Type", "application/jose+json")], b"{}")).unwrap();
        assert!(req.starts_with("POST /a HTTP/1.1\r\nHost: [::1]:14000\r\n"), "{req}");
        assert!(req.ends_with("Content-Type: application/jose+json\r\nContent-Length: 2\r\n\r\n{}"), "{req}");
        let get = String::from_utf8(request("GET", &Url::parse("https://x/").unwrap(), &[], b"")).unwrap();
        assert!(get.contains("Host: x\r\n") && !get.contains("Content-Length"), "{get}");
    }

    #[test]
    fn responses() {
        let r = parse_response(b"HTTP/1.1 201 Created\r\nLocation: https://x/o/1\r\nReplay-Nonce: abc\r\nContent-Length: 2\r\n\r\n{}extra", false).unwrap();
        assert_eq!((r.status, r.header("location"), r.header("REPLAY-NONCE"), r.body.as_slice()), (201, Some("https://x/o/1"), Some("abc"), &b"{}"[..]));
        let chunked = parse_response(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n2;x=y\r\nde\r\n0\r\n\r\n", false).unwrap();
        assert_eq!(chunked.body, b"abcde");
        let until_close = parse_response(b"HTTP/1.0 200 OK\r\n\r\nall of it", false).unwrap();
        assert_eq!(until_close.body, b"all of it");
        assert!(parse_response(b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nshort", false).is_err());
        assert_eq!(parse_response(b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\nReplay-Nonce: n\r\n\r\n", true).unwrap().header("replay-nonce"), Some("n"), "HEAD");
        assert!(parse_response(b"SSH-2.0\r\n\r\n", false).is_err());
        let retry = |v: &str| parse_response(format!("HTTP/1.1 200 OK\r\nRetry-After: {v}\r\n\r\n").as_bytes(), false).unwrap().retry_after(784_111_777);
        assert_eq!(retry("120"), Some(120));
        assert_eq!(retry("Sun, 06 Nov 1994 08:49:37 GMT"), Some(0));
        assert_eq!(retry("Sun, 06 Nov 1994 08:59:37 GMT"), Some(600));
        assert_eq!(retry("soon"), None);
    }
}
