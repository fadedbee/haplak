//! A signed session cookie, as Plug.Session's cookie store keeps one in
//! Phoenix: the session's values in a token signed with the app's secret,
//! so any node holding the secret accepts it.  The browser can read the
//! values (they are signed, not encrypted), but cannot change them.

use crate::core::cookie;
use crate::core::token::{DEFAULT_MAX_AGE_SECS, Signer};
use crate::live_view::Session;
use crate::pages::OpenPages;
use axum::http::{HeaderMap, HeaderName, header};
use std::sync::Arc;

/// What the cookie's token is signed for, so no other token passes as one.
const PURPOSE: &str = "cookie";

/// The session key holding when the session was issued (unix
/// milliseconds), so
/// an app can end every session issued before a moment ("log out
/// everywhere").  Set by [`SessionCookie::put`].
pub const ISSUED_KEY: &str = "_iat";
/// The session key holding when the session expires (unix seconds).
const EXPIRES_KEY: &str = "_exp";

/// Reads and writes the session cookie.  Give it to
/// [`Live::session_cookie`](crate::Live::session_cookie), and use
/// [`put`](Self::put) and [`clear`](Self::clear) in the plain HTTP routes
/// that log in and out (a WebSocket cannot set cookies).
#[derive(Clone)]
pub struct SessionCookie {
    name: String,
    signer: Arc<Signer>,
    max_age_secs: i64,
    /// How long a remembered session lasts ("remember me").
    long_secs: i64,
    secure: bool,
    /// The pages open with it, which `Live` shares when given this cookie.
    pages: OpenPages,
}

impl SessionCookie {
    /// A cookie called `name`, signed with a key derived from `secret`
    /// (the same secret `Live::new` takes).
    pub fn new(secret: &[u8], name: &str) -> Self {
        SessionCookie { name: name.to_string(), signer: Arc::new(Signer::new(secret)), max_age_secs: DEFAULT_MAX_AGE_SECS, long_secs: DEFAULT_MAX_AGE_SECS, secure: false, pages: OpenPages::default() }
    }

    /// How long a session lasts (two weeks by default).
    pub fn max_age(mut self, secs: i64) -> Self {
        self.max_age_secs = secs;
        self
    }

    pub fn max_age_secs(&self) -> i64 {
        self.max_age_secs
    }

    /// How long a session made with [`put_long`](Self::put_long) lasts
    /// ("remember me"); as long as [`max_age`](Self::max_age) by default.
    pub fn long_max_age(mut self, secs: i64) -> Self {
        self.long_secs = secs;
        self
    }

    /// The longest a session can last: what page tokens should allow.
    pub fn longest_secs(&self) -> i64 {
        self.max_age_secs.max(self.long_secs)
    }

    /// The live pages open with this cookie (once [`Live::session_cookie`](crate::Live::session_cookie)
    /// has it), which can be told to leave this node.
    pub fn pages(&self) -> &OpenPages {
        &self.pages
    }

    /// Whether the cookie is marked `Secure` (sent over HTTPS only); off by
    /// default.  Turn it on when the site is served only over HTTPS.
    pub fn secure(mut self, on: bool) -> Self {
        self.secure = on;
        self
    }

    /// The `Set-Cookie` header for a session holding `values`, for a
    /// response: `(sessions.put(&[("staff", name)]), Redirect::to("/"))`.
    /// It records when it was issued ([`ISSUED_KEY`]), and lasts
    /// [`max_age_secs`](Self::max_age_secs).
    pub fn put(&self, values: &[(&str, &str)]) -> [(HeaderName, String); 1] {
        self.put_at(values, now_ms(), self.max_age_secs)
    }

    /// As [`put`](Self::put), for a session to remember for longer
    /// ([`long_max_age`](Self::long_max_age)).
    pub fn put_long(&self, values: &[(&str, &str)]) -> [(HeaderName, String); 1] {
        self.put_at(values, now_ms(), self.long_secs)
    }

    /// As [`put`](Self::put), keeping `session`'s other values (`values` replace any of
    /// the same names): for a login, say, which mustn't lose what the app keeps in the
    /// session, such as a basket.
    pub fn put_keeping(&self, session: &Session, values: &[(&str, &str)]) -> [(HeaderName, String); 1] {
        let kept = session.iter().filter(|(k, _)| !values.iter().any(|(n, _)| n == k)).map(|(k, v)| (k.as_str(), v.as_str()));
        let all: Vec<(&str, &str)> = kept.chain(values.iter().copied()).collect();
        self.put(&all)
    }

    fn put_at(&self, values: &[(&str, &str)], now_ms: i64, max_age: i64) -> [(HeaderName, String); 1] {
        let now = now_ms / 1000;
        let mut data: serde_json::Map<String, serde_json::Value> =
            values.iter().filter(|(k, _)| *k != ISSUED_KEY && *k != EXPIRES_KEY).map(|(k, v)| (k.to_string(), (*v).into())).collect();
        data.insert(ISSUED_KEY.into(), now_ms.to_string().into());
        data.insert(EXPIRES_KEY.into(), (now + max_age).to_string().into());
        let token = self.signer.sign(PURPOSE, &data.into(), now);
        [(header::SET_COOKIE, cookie::set(&self.name, &token, max_age, self.secure))]
    }

    /// The `Set-Cookie` header that ends the session.
    pub fn clear(&self) -> [(HeaderName, String); 1] {
        [(header::SET_COOKIE, cookie::set(&self.name, "", 0, self.secure))]
    }

    /// The session a request carries: empty without a valid cookie.
    pub fn read(&self, headers: &HeaderMap) -> Session {
        self.read_at(headers, now())
    }

    fn read_at(&self, headers: &HeaderMap, now: i64) -> Session {
        let values = headers.get_all(header::COOKIE).iter().filter_map(|v| v.to_str().ok());
        let session: Session = cookie::find(values, &self.name)
            .and_then(|token| self.signer.verify(PURPOSE, token, now, self.longest_secs()).ok())
            .and_then(|data| data.as_object().cloned())
            .map(|m| m.into_iter().filter_map(|(k, v)| Some((k, v.as_str()?.to_string()))).collect())
            .unwrap_or_default();
        // A session made for the usual time is not good for the longer one.
        match session.get(EXPIRES_KEY).and_then(|e| e.parse::<i64>().ok()) {
            Some(exp) if now <= exp => session.into_iter().filter(|(k, _)| k != EXPIRES_KEY).collect(),
            _ => Session::new(),
        }
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    fn request(set_cookie: &str) -> HeaderMap {
        let pair = set_cookie.split(';').next().unwrap();
        let mut h = HeaderMap::new();
        h.insert(header::COOKIE, HeaderValue::from_str(&format!("other=1; {pair}")).unwrap());
        h
    }

    #[test]
    fn put_keeping_keeps_the_other_values_and_replaces_its_own() {
        let c = SessionCookie::new(b"secret", "session");
        let [(_, first)] = c.put(&[("basket", "b1"), ("user", "ann")]);
        let [(_, next)] = c.put_keeping(&c.read(&request(&first)), &[("user", "bob")]);
        let session = c.read(&request(&next));
        assert_eq!(session.get("basket").map(String::as_str), Some("b1"));
        assert_eq!(session.get("user").map(String::as_str), Some("bob"));
        assert!(session.contains_key(ISSUED_KEY));
    }

    #[test]
    fn a_session_is_read_by_any_node_with_the_secret_until_it_expires() {
        let a = SessionCookie::new(b"cluster secret", "s").max_age(60);
        let other_node = SessionCookie::new(b"cluster secret", "s").max_age(60);
        let [(_, set)] = a.put_at(&[("staff", "ann")], 1_000_000, 60);
        assert!(set.ends_with("; Path=/; HttpOnly; SameSite=Strict; Max-Age=60"), "{set}");
        let h = request(&set);
        assert_eq!(other_node.read_at(&h, 1_059).get("staff").map(String::as_str), Some("ann"));
        assert_eq!(other_node.read_at(&h, 1_059).get(ISSUED_KEY).map(String::as_str), Some("1000000"), "it says when it was issued, in ms");
        assert!(other_node.read_at(&h, 1_061).is_empty(), "expired");
        // Remembered for longer, it outlives the usual age, but a usual one doesn't.
        let long = SessionCookie::new(b"cluster secret", "s").max_age(60).long_max_age(600);
        let [(_, remembered)] = long.put_at(&[("staff", "ann")], 1_000_000, 600);
        assert!(remembered.ends_with("Max-Age=600"), "{remembered}");
        assert_eq!(long.read_at(&request(&remembered), 1_500).get("staff").map(String::as_str), Some("ann"));
        assert!(long.read_at(&h, 1_500).is_empty(), "a usual session ends at its own age");
        assert!(SessionCookie::new(b"another secret", "s").read_at(&h, 1_000).is_empty());
        assert!(SessionCookie::new(b"cluster secret", "t").read_at(&h, 1_000).is_empty(), "another cookie");
    }

    #[test]
    fn a_tampered_or_cleared_session_is_empty() {
        let c = SessionCookie::new(b"k", "s");
        let [(_, set)] = c.put_at(&[("staff", "ann")], 1_000_000, 60);
        let forged = set.replacen("s=", "s=x", 1);
        assert!(c.read_at(&request(&forged), 1_000).is_empty());
        let [(_, cleared)] = c.clear();
        assert!(cleared.starts_with("s=; ") && cleared.ends_with("Max-Age=0"), "{cleared}");
        assert!(c.read_at(&request(&cleared), 1_000).is_empty());
        // A page token is not a session cookie.
        let page = Signer::new(b"k").sign("session", &serde_json::json!({"staff": "ann"}), 1_000);
        assert!(c.read_at(&request(&format!("s={page}")), 1_000).is_empty());
    }

    #[test]
    fn a_secure_cookie_says_so() {
        let c = SessionCookie::new(b"k", "s").max_age(60).secure(true);
        let [(_, set)] = c.put_at(&[("staff", "ann")], 1_000_000, 60);
        assert!(set.ends_with("; Max-Age=60; Secure"), "{set}");
        assert_eq!(c.read_at(&request(&set), 1_000).get("staff").map(String::as_str), Some("ann"));
        let [(_, cleared)] = c.clear();
        assert!(cleared.ends_with("Max-Age=0; Secure"), "{cleared}");
        let [(_, plain)] = SessionCookie::new(b"k", "s").put_at(&[], 1_000_000, 60);
        assert!(!plain.contains("Secure"), "off by default");
    }
}
