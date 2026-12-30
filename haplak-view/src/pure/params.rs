//! Parameters: from the URL's path and query, from a form (sent URL-encoded
//! by `phx-change` and `phx-submit`), or from a click's `phx-value-*`
//! attributes.  A form field the user has not touched yet arrives as
//! `_unused_NAME` beside `NAME`; [`Params::used`] says which were touched.

use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Params(pub BTreeMap<String, String>);

impl Params {
    pub fn new() -> Self {
        Params::default()
    }

    /// `a=1&b=x+y&c=%C2%A3`.  A repeated name keeps its last value.
    pub fn from_urlencoded(s: &str) -> Self {
        let mut p = Params::new();
        p.extend_urlencoded(s);
        p
    }

    pub fn extend_urlencoded(&mut self, s: &str) {
        for pair in s.split('&').filter(|p| !p.is_empty()) {
            let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
            self.0.insert(decode(k), decode(v));
        }
    }

    /// A JSON object's members, strings as they are and other values as
    /// JSON text (`phx-value-*` and `JS.push` values).
    pub fn extend_json(&mut self, v: &Value) {
        if let Value::Object(m) = v {
            for (k, v) in m {
                let s = match v {
                    Value::String(s) => s.clone(),
                    Value::Null => String::new(),
                    other => other.to_string(),
                };
                self.0.insert(k.clone(), s);
            }
        }
    }

    pub fn get(&self, name: &str) -> Option<&str> {
        self.0.get(name).map(String::as_str)
    }

    /// The value of `name`, or `""`.
    pub fn value(&self, name: &str) -> &str {
        self.get(name).unwrap_or("")
    }

    pub fn insert(&mut self, name: impl Into<String>, value: impl Into<String>) {
        self.0.insert(name.into(), value.into());
    }

    /// Whether the user has touched field `name` (always so for a submit).
    pub fn used(&self, name: &str) -> bool {
        // An item's field (`lines[0][qty]`) is marked in its last part.
        let at = name.rfind('[').filter(|_| name.ends_with(']')).map_or(0, |i| i + 1);
        !self.0.contains_key(&format!("{}_unused_{}", &name[..at], &name[at..]))
    }

    /// The field that changed, for a `phx-change` event.
    pub fn target(&self) -> Option<&str> {
        self.get("_target").filter(|t| *t != "undefined")
    }

    /// The parameters with `_unused_` and `_target` entries removed.
    pub fn fields(&self) -> Params {
        Params(self.0.iter().filter(|(k, _)| !k.starts_with("_unused_") && !k.contains("[_unused_") && *k != "_target").map(|(k, v)| (k.clone(), v.clone())).collect())
    }
}

/// Percent-decoding, with `+` as a space.  Invalid escapes are kept as they
/// are; invalid UTF-8 is replaced.
pub fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < b.len() && b[i + 1].is_ascii_hexdigit() && b[i + 2].is_ascii_hexdigit() => {
                let hex = |c: u8| (c as char).to_digit(16).unwrap_or(0) as u8;
                out.push(hex(b[i + 1]) * 16 + hex(b[i + 2]));
                i += 2;
            }
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Percent-encoding for a query string or form value.
pub fn encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => (b as char).to_string(),
            b' ' => "+".to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// Percent-encoding for one segment of a path (`routes!` uses it): as
/// [`encode`], but a space is `%20`, since `+` in a path is a plus.
pub fn encode_segment(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn forms_decode_and_say_which_fields_were_touched() {
        let p = Params::from_urlencoded("_unused_memo=&amount=12.50&memo=&_target=amount&holder=Ann+O%27Neil+%C2%A3");
        assert_eq!(p.value("amount"), "12.50");
        assert_eq!(p.value("holder"), "Ann O'Neil £");
        assert!(p.used("amount") && !p.used("memo"));
        assert_eq!(p.target(), Some("amount"));
        assert_eq!(p.fields().0.keys().collect::<Vec<_>>(), ["amount", "holder", "memo"]);
        assert_eq!(p.value("missing"), "");
    }

    #[test]
    fn odd_escapes_are_kept() {
        assert_eq!(decode("100%"), "100%");
        assert_eq!(decode("%zz%4"), "%zz%4");
        assert_eq!(decode("a=b"), "a=b");
        assert_eq!(decode(&encode("a b&c=£")), "a b&c=£");
    }

    #[test]
    fn click_values_are_strings() {
        let mut p = Params::new();
        p.extend_json(&json!({"id": "7", "n": 3, "none": null}));
        assert_eq!((p.value("id"), p.value("n"), p.value("none")), ("7", "3", ""));
    }
}
