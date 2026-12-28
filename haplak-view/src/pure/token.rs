//! Signed tokens: the page's `data-phx-session`, the CSRF token the client
//! sends when it connects, and flash messages carried across navigation.
//!
//! A token is `BODY.MAC`, both URL-safe base64: `BODY` is the JSON
//! `{"p": purpose, "v": TOKEN_VSN, "iat": issued_at, "d": data}` and `MAC` its
//! HMAC-SHA256.  The purpose stops a token made for one use being accepted
//! for another.  The time is always passed in, in Unix seconds.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ring::hmac;
use serde_json::{Value, json};

/// Changed whenever what tokens hold changes, so old ones are refused.
pub const TOKEN_VSN: u64 = 1;

/// Phoenix's default: two weeks.
pub const DEFAULT_MAX_AGE_SECS: i64 = 14 * 24 * 3600;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenError {
    /// Not a token, not signed with this key, or not made for this purpose.
    Invalid,
    /// Older than its maximum age (or issued in the future).
    Expired,
    /// Made by an older version of haplak-view.
    Outdated,
}

pub struct Signer(hmac::Key);

impl Signer {
    /// A signer whose key is derived from `secret`, which every node that
    /// must accept the tokens shares.
    pub fn new(secret: &[u8]) -> Self {
        let tag = hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, secret), b"haplak-view tokens");
        Signer(hmac::Key::new(hmac::HMAC_SHA256, tag.as_ref()))
    }

    pub fn sign(&self, purpose: &str, data: &Value, now: i64) -> String {
        let body = json!({"p": purpose, "v": TOKEN_VSN, "iat": now, "d": data}).to_string();
        let body = URL_SAFE_NO_PAD.encode(body);
        let mac = hmac::sign(&self.0, body.as_bytes());
        format!("{body}.{}", URL_SAFE_NO_PAD.encode(mac.as_ref()))
    }

    pub fn verify(&self, purpose: &str, token: &str, now: i64, max_age_secs: i64) -> Result<Value, TokenError> {
        let (body, mac) = token.split_once('.').ok_or(TokenError::Invalid)?;
        let mac = URL_SAFE_NO_PAD.decode(mac).map_err(|_| TokenError::Invalid)?;
        hmac::verify(&self.0, body.as_bytes(), &mac).map_err(|_| TokenError::Invalid)?;
        let body = URL_SAFE_NO_PAD.decode(body).map_err(|_| TokenError::Invalid)?;
        let mut v: Value = serde_json::from_slice(&body).map_err(|_| TokenError::Invalid)?;
        if v["p"] != purpose {
            return Err(TokenError::Invalid);
        }
        if v["v"] != TOKEN_VSN {
            return Err(TokenError::Outdated);
        }
        let iat = v["iat"].as_i64().ok_or(TokenError::Invalid)?;
        if iat > now || now - iat > max_age_secs {
            return Err(TokenError::Expired);
        }
        Ok(v["d"].take())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_verify_for_their_purpose_and_age_with_the_same_secret() {
        let a = Signer::new(b"cluster secret");
        let other_node = Signer::new(b"cluster secret");
        let t = a.sign("session", &json!({"view": "/accounts"}), 1_000);
        assert_eq!(other_node.verify("session", &t, 1_010, 60), Ok(json!({"view": "/accounts"})));
        assert_eq!(a.verify("csrf", &t, 1_010, 60), Err(TokenError::Invalid), "another purpose");
        assert_eq!(a.verify("session", &t, 1_061, 60), Err(TokenError::Expired));
        assert_eq!(a.verify("session", &t, 999, 60), Err(TokenError::Expired), "from the future");
        assert_eq!(Signer::new(b"other").verify("session", &t, 1_010, 60), Err(TokenError::Invalid));
    }

    #[test]
    fn tampered_tokens_are_refused() {
        let s = Signer::new(b"k");
        let t = s.sign("session", &json!({"admin": false}), 0);
        let (body, mac) = t.split_once('.').unwrap();
        let forged = URL_SAFE_NO_PAD.encode(json!({"p": "session", "v": TOKEN_VSN, "iat": 0, "d": {"admin": true}}).to_string());
        assert_eq!(s.verify("session", &format!("{forged}.{mac}"), 0, 60), Err(TokenError::Invalid));
        assert_eq!(s.verify("session", body, 0, 60), Err(TokenError::Invalid));
        assert_eq!(s.verify("session", "", 0, 60), Err(TokenError::Invalid));
        assert_eq!(s.verify("session", "a.b", 0, 60), Err(TokenError::Invalid));
    }

    #[test]
    fn tokens_from_another_version_are_outdated() {
        let s = Signer::new(b"k");
        let body = URL_SAFE_NO_PAD.encode(json!({"p": "x", "v": TOKEN_VSN + 1, "iat": 0, "d": null}).to_string());
        let mac = hmac::sign(&s.0, body.as_bytes());
        let t = format!("{body}.{}", URL_SAFE_NO_PAD.encode(mac.as_ref()));
        assert_eq!(s.verify("x", &t, 0, 60), Err(TokenError::Outdated));
    }
}
