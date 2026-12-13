//! When to order a certificate.
//!
//! With ACME Renewal Information (RFC 9773), the server suggests a window,
//! and the client renews at a random moment in it (so that a fleet does not
//! renew all at once).  Without it, a certificate is renewed two thirds of
//! the way through its lifetime, which follows Let's Encrypt as lifetimes
//! shorten.  Times are unix seconds.

use super::der::{rfc3339, CertInfo};
use super::names::same_names;

/// The window the server suggests for renewing a certificate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Window {
    pub start: i64,
    pub end: i64,
}

/// Reads a renewalInfo response body.
pub fn parse_ari(body: &[u8]) -> Result<Window, String> {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Ari {
        suggested_window: Sw,
    }
    #[derive(serde::Deserialize)]
    struct Sw {
        start: String,
        end: String,
    }
    let a: Ari = serde_json::from_slice(body).map_err(|e| format!("renewalInfo: {e}"))?;
    let w = Window { start: rfc3339(&a.suggested_window.start)?, end: rfc3339(&a.suggested_window.end)? };
    if w.end < w.start {
        return Err("renewalInfo: the window ends before it starts".into());
    }
    Ok(w)
}

/// What to do about the certificate held.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Plan {
    /// Order one now, for this reason.
    Now(String),
    /// Renew at this time.
    At(i64),
}

/// Decides when to renew.  `have` is the certificate held (if any),
/// `names` those it should carry, `same_server` whether it came from the
/// configured ACME server (as recorded: one not recorded counts as from
/// another), `ari` the server's window (if it offers one), and `frac` a
/// random number in `[0, 1)` choosing the moment.
pub fn plan(have: Option<&CertInfo>, names: &[String], same_server: bool, now: i64, ari: Option<Window>, frac: f64) -> Plan {
    let Some(c) = have else { return Plan::Now("no certificate yet".into()) };
    if !same_names(&c.names, names) {
        return Plan::Now(format!("the certificate is for {}, not {}", c.names.join(", "), names.join(", ")));
    }
    if !same_server {
        return Plan::Now("the certificate held is from another ACME server (or one not recorded)".into());
    }
    if now >= c.not_after {
        return Plan::Now("the certificate has expired".into());
    }
    let at = match ari {
        Some(w) => w.start + ((w.end - w.start) as f64 * frac.clamp(0.0, 1.0)) as i64,
        None => c.not_before + (c.not_after - c.not_before) * 2 / 3,
    };
    if now >= at { Plan::Now("renewal is due".into()) } else { Plan::At(at) }
}

/// How long to wait before attempt `failures + 1` after `failures` failed
/// orders in a row: `first_ms`, doubling, at most `max_ms`.
pub fn backoff_ms(failures: u32, first_ms: u64, max_ms: u64) -> u64 {
    first_ms.saturating_mul(1u64 << failures.saturating_sub(1).min(32)).min(max_ms)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cert(not_before: i64, not_after: i64) -> CertInfo {
        CertInfo { serial: vec![1], not_before, not_after, spki: vec![], names: vec!["www.x.org".into(), "node1.x.org".into()], aki: None }
    }

    #[test]
    fn plans() {
        let names = vec!["node1.x.org".to_string(), "WWW.x.org".to_string()];
        let c = cert(0, 90 * 86_400);
        assert!(matches!(plan(None, &names, true, 5, None, 0.5), Plan::Now(_)));
        assert_eq!(plan(Some(&c), &names, true, 5, None, 0.5), Plan::At(60 * 86_400), "two thirds of the lifetime");
        assert!(matches!(plan(Some(&c), &names, true, 60 * 86_400, None, 0.5), Plan::Now(_)));
        assert!(matches!(plan(Some(&c), &names[..1], true, 5, None, 0.5), Plan::Now(why) if why.contains("not node1.x.org")));
        let w = Window { start: 1000, end: 2000 };
        assert_eq!(plan(Some(&c), &names, true, 5, Some(w), 0.25), Plan::At(1250), "a random moment in the window");
        assert!(matches!(plan(Some(&c), &names, true, 1500, Some(w), 0.25), Plan::Now(_)));
        assert!(matches!(plan(Some(&c), &names, false, 5, None, 0.5), Plan::Now(why) if why.contains("another ACME server")));
        assert!(matches!(plan(Some(&c), &names, true, 91 * 86_400, Some(Window { start: i64::MAX - 1, end: i64::MAX }), 0.0), Plan::Now(why) if why.contains("expired")));
    }

    #[test]
    fn renewal_info_and_backoff() {
        let w = parse_ari(br#"{"suggestedWindow":{"start":"2026-11-21T00:00:00Z","end":"2026-11-22T00:00:00Z"},"explanationURL":"https://x"}"#).unwrap();
        assert_eq!(w.end - w.start, 86_400);
        assert!(parse_ari(br#"{"suggestedWindow":{"start":"2026-11-22T00:00:00Z","end":"2026-11-21T00:00:00Z"}}"#).is_err());
        assert!(parse_ari(b"{}").is_err());
        let b: Vec<u64> = (1..=6).map(|f| backoff_ms(f, 100, 1000)).collect();
        assert_eq!(b, [100, 200, 400, 800, 1000, 1000]);
        assert_eq!(backoff_ms(200, u64::MAX / 2, u64::MAX), u64::MAX, "no overflow");
    }
}
