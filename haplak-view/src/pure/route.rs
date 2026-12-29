//! Path patterns, as axum writes them: `/accounts/{number}`.  The same
//! pattern routes the first HTTP request and, during live navigation, the
//! URL a join asks for.

use super::params::{Params, decode};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pattern {
    source: String,
    segments: Vec<Segment>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Segment {
    Fixed(String),
    Param(String),
}

impl Pattern {
    /// Panics on a malformed pattern, as axum does: patterns are written by
    /// the programmer.
    pub fn new(pattern: &str) -> Self {
        assert!(pattern.starts_with('/'), "a route must start with '/': {pattern:?}");
        let segments = split(pattern)
            .map(|s| match s.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
                Some(name) => {
                    assert!(!name.is_empty() && !name.contains(['{', '}', '*']), "bad parameter in {pattern:?}");
                    Segment::Param(name.to_string())
                }
                None => {
                    assert!(!s.contains(['{', '}']), "bad segment in {pattern:?}");
                    Segment::Fixed(s.to_string())
                }
            })
            .collect();
        Pattern { source: pattern.to_string(), segments }
    }

    pub fn as_str(&self) -> &str {
        &self.source
    }

    /// Orders patterns that match the same path by which has it, the first having it, as axum
    /// does: from the left, fixed text comes before a parameter, so `/products/new` comes before
    /// `/products/{id}`, whichever was added first.
    pub fn precedence(&self) -> Vec<bool> {
        self.segments.iter().map(|s| matches!(s, Segment::Param(_))).collect()
    }

    /// The path parameters, if `path` (without its query) matches.
    pub fn matches(&self, path: &str) -> Option<Params> {
        let parts: Vec<&str> = split(path).collect();
        if parts.len() != self.segments.len() {
            return None;
        }
        let mut p = Params::new();
        for (seg, part) in self.segments.iter().zip(parts) {
            match seg {
                Segment::Fixed(f) if f == part => {}
                Segment::Fixed(_) => return None,
                Segment::Param(name) => p.insert(name.clone(), decode(part)),
            }
        }
        Some(p)
    }
}

fn split(path: &str) -> impl Iterator<Item = &str> {
    path.split('/').filter(|s| !s.is_empty())
}

/// `https://host:1/a/b?x=1#f` → (`/a/b`, `x=1`); a bare path works too.
pub fn path_and_query(url: &str) -> (&str, &str) {
    let rest = match url.find("://") {
        Some(i) => {
            let after = &url[i + 3..];
            after.find('/').map_or("/", |j| &after[j..])
        }
        None => url,
    };
    let rest = rest.split('#').next().unwrap_or("");
    match rest.split_once('?') {
        Some((p, q)) => (if p.is_empty() { "/" } else { p }, q),
        None => (if rest.is_empty() { "/" } else { rest }, ""),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns_match_paths_and_take_parameters() {
        let p = Pattern::new("/accounts/{number}");
        assert_eq!(p.matches("/accounts/00000007").unwrap().value("number"), "00000007");
        assert_eq!(p.matches("/accounts/a%20b/").unwrap().value("number"), "a b");
        assert!(p.matches("/accounts").is_none() && p.matches("/accounts/1/x").is_none() && p.matches("/staff/1").is_none());
        assert_eq!(Pattern::new("/").matches("/"), Some(Params::new()));
    }

    #[test]
    fn fixed_text_has_a_path_before_a_parameter_does() {
        let first = |patterns: &[&str], path: &str| {
            let matching = patterns.iter().map(|p| Pattern::new(p)).filter(|p| p.matches(path).is_some());
            matching.min_by_key(Pattern::precedence).map(|p| p.as_str().to_string())
        };
        let products = ["/products/{id}", "/products/new", "/{kind}/new"];
        assert_eq!(first(&products, "/products/new").as_deref(), Some("/products/new"));
        assert_eq!(first(&products, "/products/7").as_deref(), Some("/products/{id}"));
        assert_eq!(first(&products, "/orders/new").as_deref(), Some("/{kind}/new"));
        // From the left: the first difference decides.
        assert_eq!(first(&["/{a}/b/c", "/a/{b}/{c}"], "/a/b/c").as_deref(), Some("/a/{b}/{c}"));
    }

    mod paths {
        haplak_view_macros::routes! {
            home = "/",
            account = "/accounts/{number}",
            document = "/accounts/{number}/documents/{index}",
        }
    }

    #[test]
    fn named_routes_build_paths_their_patterns_match() {
        assert_eq!((paths::HOME, paths::home()), ("/", "/".to_string()));
        for number in ["00000007", "a b", "a/b", "50%+1", "café?#&"] {
            let path = paths::document(number, 3);
            let p = Pattern::new(paths::DOCUMENT).matches(&path).unwrap_or_else(|| panic!("{path}"));
            assert_eq!((p.value("number"), p.value("index")), (number, "3"), "{path}");
        }
        assert!(Pattern::new(paths::ACCOUNT).matches(&paths::account("x")).is_some());
    }

    #[test]
    #[should_panic(expected = "must start with")]
    fn patterns_start_with_a_slash() {
        Pattern::new("accounts");
    }

    #[test]
    fn urls_split_into_path_and_query() {
        assert_eq!(path_and_query("http://127.0.0.1:8090/accounts/1?x=1#top"), ("/accounts/1", "x=1"));
        assert_eq!(path_and_query("http://host"), ("/", ""));
        assert_eq!(path_and_query("/a?b"), ("/a", "b"));
        assert_eq!(path_and_query(""), ("/", ""));
    }
}
