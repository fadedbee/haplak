//! Cookies: finding one in a `Cookie` header, and making a `Set-Cookie`
//! value.

/// The value of cookie `name` in one or more `Cookie` header values.
pub fn find<'a>(headers: impl IntoIterator<Item = &'a str>, name: &str) -> Option<&'a str> {
    headers.into_iter().flat_map(|h| h.split(';')).filter_map(|p| p.trim().split_once('=')).find(|(k, _)| *k == name).map(|(_, v)| v)
}

/// A `Set-Cookie` value for the whole site, kept from scripts and other
/// sites: `name=value; Path=/; HttpOnly; SameSite=Strict; Max-Age=...`.
/// An empty `value` with `max_age_secs` 0 clears it.  With `secure`, it
/// also gets `; Secure`, so browsers send it over HTTPS only.
pub fn set(name: &str, value: &str, max_age_secs: i64, secure: bool) -> String {
    let secure = if secure { "; Secure" } else { "" };
    format!("{name}={value}; Path=/; HttpOnly; SameSite=Strict; Max-Age={max_age_secs}{secure}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cookies_are_found_by_their_whole_name() {
        assert_eq!(find(["a=1; s=x.y; b=2"], "s"), Some("x.y"));
        assert_eq!(find(["s_old=1", "s=2"], "s"), Some("2"));
        assert_eq!(find(["s_old=1"], "s"), None);
        assert_eq!(set("s", "v", 60, false), "s=v; Path=/; HttpOnly; SameSite=Strict; Max-Age=60");
        assert_eq!(set("s", "v", 60, true), "s=v; Path=/; HttpOnly; SameSite=Strict; Max-Age=60; Secure");
    }
}
