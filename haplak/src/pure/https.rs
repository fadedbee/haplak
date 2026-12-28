//! Where a plain HTTP request is sent when the app serves HTTPS.

/// The HTTPS address for a request that came to `host` (its `Host` header, perhaps with a
/// port) for `path` (with its query), when HTTPS is served on `port`; `None` for a host
/// that isn't a plain name or address (so nothing odd goes into a `Location`).
pub fn location(host: &str, path: &str, port: u16) -> Option<String> {
    let name = match host.strip_prefix('[') {
        // An IPv6 address, `[::1]:80`.
        Some(rest) => format!("[{}]", rest.split(']').next()?),
        None => host.split(':').next()?.to_string(),
    };
    let fine = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '[' | ']' | ':');
    if name.is_empty() || name == "[]" || !name.chars().all(fine) || !path.starts_with('/') || path.starts_with("//") {
        return None;
    }
    let port = if port == 443 { String::new() } else { format!(":{port}") };
    Some(format!("https://{}{port}{path}", name.to_ascii_lowercase()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visitors_are_sent_to_https() {
        assert_eq!(location("Shop.Example", "/products?shown=8", 443).as_deref(), Some("https://shop.example/products?shown=8"));
        assert_eq!(location("shop.example:80", "/", 443).as_deref(), Some("https://shop.example/"));
        assert_eq!(location("127.0.0.1:8080", "/", 8443).as_deref(), Some("https://127.0.0.1:8443/"));
        assert_eq!(location("[::1]:80", "/up", 443).as_deref(), Some("https://[::1]/up"));
    }

    #[test]
    fn odd_hosts_and_paths_are_refused() {
        assert_eq!(location("", "/", 443), None);
        assert_eq!(location("evil.example/x", "/", 443), None);
        assert_eq!(location("a b", "/", 443), None);
        assert_eq!(location("shop.example", "//evil.example/", 443), None);
        assert_eq!(location("shop.example", "x", 443), None);
    }
}
