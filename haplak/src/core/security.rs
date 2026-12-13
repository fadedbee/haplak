//! The security headers every response gets: a strict Content Security Policy, and the
//! headers that stop a page being framed, sniffed or leaking its address. An app loosens
//! them with [`Security::allow`] (a source for one of the policy's directives) and the
//! rest of the builder.

/// The policy's directives, and their sources, before an app adds any.
const STRICT: &[(&str, &str)] = &[
    ("default-src", "'self'"),
    ("script-src", "'self'"),
    ("style-src", "'self'"),
    // `blob:` for an upload's preview (`<.live_img_preview>`), made in the page.
    ("img-src", "'self' data: blob:"),
    ("font-src", "'self'"),
    ("connect-src", "'self'"),
    ("object-src", "'none'"),
    ("base-uri", "'self'"),
    ("form-action", "'self'"),
    ("frame-ancestors", "'none'"),
];

/// How long browsers remember to use HTTPS only (`Strict-Transport-Security`), by default:
/// a year.
pub const HSTS_SECS: u64 = 365 * 24 * 60 * 60;

/// The security headers, and how strict they are.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Security {
    /// Each directive and its sources, in order.
    csp: Vec<(String, Vec<String>)>,
    hsts_secs: u64,
    framing: bool,
    off: bool,
}

impl Default for Security {
    fn default() -> Security {
        Security::strict()
    }
}

impl Security {
    /// The default: scripts, styles, fonts and connections from the site itself only;
    /// pictures from the site, `data:` URLs, or made in the page (an upload's preview); no
    /// plugins; forms posted only to the site; never in a frame.
    pub fn strict() -> Security {
        let csp = STRICT.iter().map(|(d, s)| (d.to_string(), s.split(' ').map(String::from).collect())).collect();
        Security { csp, hsts_secs: HSTS_SECS, framing: false, off: false }
    }

    /// No security headers at all (for an app behind a proxy that adds its own).
    pub fn off() -> Security {
        Security { off: true, ..Security::strict() }
    }

    /// Adds `source` to the policy's `directive` (`allow("img-src",
    /// "https://images.example.com")`), adding the directive if it has none. A directive
    /// that was `'none'` loses it.
    pub fn allow(mut self, directive: &str, source: &str) -> Security {
        match self.csp.iter_mut().find(|(d, _)| d == directive) {
            Some((_, sources)) => {
                sources.retain(|s| s != "'none'");
                if !sources.iter().any(|s| s == source) {
                    sources.push(source.to_string());
                }
            }
            None => self.csp.push((directive.to_string(), vec![source.to_string()])),
        }
        self
    }

    /// Lets other sites show the app's pages in a frame (`frame-ancestors` and
    /// `X-Frame-Options` are left out).
    pub fn allow_framing(mut self) -> Security {
        self.framing = true;
        self.csp.retain(|(d, _)| d != "frame-ancestors");
        self
    }

    /// How long browsers keep to HTTPS after seeing the site over it (0 sends no
    /// `Strict-Transport-Security`).
    pub fn hsts_secs(mut self, secs: u64) -> Security {
        self.hsts_secs = secs;
        self
    }

    /// The policy, as its header's value.
    pub fn policy(&self) -> String {
        self.csp.iter().map(|(d, s)| format!("{d} {}", s.join(" "))).collect::<Vec<_>>().join("; ")
    }

    /// Every header, with its value, for a response served over HTTPS or not
    /// (`Strict-Transport-Security` is only sent over HTTPS, as browsers ignore it
    /// otherwise).
    pub fn headers(&self, https: bool) -> Vec<(&'static str, String)> {
        if self.off {
            return Vec::new();
        }
        let mut headers = vec![
            ("content-security-policy", self.policy()),
            ("x-content-type-options", "nosniff".to_string()),
            ("referrer-policy", "strict-origin-when-cross-origin".to_string()),
            ("cross-origin-opener-policy", "same-origin".to_string()),
        ];
        if !self.framing {
            headers.push(("x-frame-options", "DENY".to_string()));
        }
        if https && self.hsts_secs > 0 {
            headers.push(("strict-transport-security", format!("max-age={}", self.hsts_secs)));
        }
        headers
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn value<'a>(headers: &'a [(&str, String)], name: &str) -> Option<&'a str> {
        headers.iter().find(|(n, _)| *n == name).map(|(_, v)| v.as_str())
    }

    #[test]
    fn strict_by_default() {
        let h = Security::default().headers(false);
        let csp = value(&h, "content-security-policy").unwrap();
        assert!(csp.starts_with("default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' data: blob:;"));
        assert!(csp.ends_with("frame-ancestors 'none'"));
        assert_eq!(value(&h, "x-content-type-options"), Some("nosniff"));
        assert_eq!(value(&h, "x-frame-options"), Some("DENY"));
        assert_eq!(value(&h, "strict-transport-security"), None, "not over plain HTTP");
        let h = Security::default().headers(true);
        assert_eq!(value(&h, "strict-transport-security"), Some("max-age=31536000"));
    }

    #[test]
    fn an_app_loosens_it() {
        let s = Security::strict().allow("img-src", "https://images.example.com").allow("img-src", "data:").allow("object-src", "'self'").allow("media-src", "'self'");
        let csp = s.policy();
        assert!(csp.contains("img-src 'self' data: blob: https://images.example.com;"), "{csp}");
        assert!(csp.contains("object-src 'self';"), "'none' goes: {csp}");
        assert!(csp.ends_with("media-src 'self'"), "{csp}");
        let framed = Security::strict().allow_framing().hsts_secs(0).headers(true);
        assert_eq!(value(&framed, "x-frame-options"), None);
        assert!(!value(&framed, "content-security-policy").unwrap().contains("frame-ancestors"));
        assert_eq!(value(&framed, "strict-transport-security"), None);
        assert!(Security::off().headers(true).is_empty());
    }
}
