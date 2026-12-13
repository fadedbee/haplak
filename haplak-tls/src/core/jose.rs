//! The JOSE parts of ACME (RFC 8555 section 6.2, RFC 7515, RFC 7638):
//! the account key as a JWK, its thumbprint, the challenge values, and
//! the flattened JWS that carries every POST.  Signing itself is left to
//! the caller (it needs randomness); this module builds what is signed and
//! assembles the result.

use super::b64;
use ring::digest::{digest, SHA256};

/// The JWK of a P-256 public key given as an uncompressed point
/// (`0x04 || x || y`), with its members in the order RFC 7638 hashes them.
pub fn jwk(point: &[u8]) -> Result<String, String> {
    if point.len() != 65 || point[0] != 4 {
        return Err("not an uncompressed P-256 point".into());
    }
    Ok(format!(r#"{{"crv":"P-256","kty":"EC","x":"{}","y":"{}"}}"#, b64::encode(&point[1..33]), b64::encode(&point[33..])))
}

/// The RFC 7638 thumbprint of a JWK built by [`jwk`].
pub fn thumbprint(jwk: &str) -> String {
    b64::encode(digest(&SHA256, jwk.as_bytes()).as_ref())
}

/// The value of the TXT record answering a DNS-01 challenge: the digest of
/// the key authorisation `token.thumbprint`.
pub fn dns01_value(token: &str, thumbprint: &str) -> String {
    b64::encode(digest(&SHA256, format!("{token}.{thumbprint}").as_bytes()).as_ref())
}

/// How a request identifies the account key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeyId {
    /// The key itself (to create or find the account).
    Jwk(String),
    /// The account's URL, once known.
    Kid(String),
}

/// The protected header of a request, base64url-encoded.
pub fn protected(nonce: &str, url: &str, key: &KeyId) -> String {
    let key = match key {
        KeyId::Jwk(jwk) => format!(r#""jwk":{jwk}"#),
        KeyId::Kid(kid) => format!(r#""kid":{}"#, serde_json::to_string(kid).expect("strings serialise")),
    };
    let json = format!(r#"{{"alg":"ES256",{key},"nonce":{},"url":{}}}"#, json_str(nonce), json_str(url));
    b64::encode(json.as_bytes())
}

/// The payload, base64url-encoded: empty for a POST-as-GET.
pub fn payload(json: Option<&serde_json::Value>) -> String {
    json.map_or_else(String::new, |v| b64::encode(v.to_string().as_bytes()))
}

/// What is signed.
pub fn signing_input(protected: &str, payload: &str) -> String {
    format!("{protected}.{payload}")
}

/// The request body: the flattened JWS JSON serialisation.
pub fn flattened(protected: &str, payload: &str, signature: &[u8]) -> String {
    format!(r#"{{"protected":"{protected}","payload":"{payload}","signature":"{}"}}"#, b64::encode(signature))
}

fn json_str(s: &str) -> String {
    serde_json::to_string(s).expect("strings serialise")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc_7638_member_order_and_rfc_8555_values() {
        let mut point = vec![4u8];
        point.extend(1..=64u8);
        let j = jwk(&point).unwrap();
        assert!(j.starts_with(r#"{"crv":"P-256","kty":"EC","x":"AQIDBAUG"#), "{j}");
        let v: serde_json::Value = serde_json::from_str(&j).unwrap();
        assert_eq!(b64::decode(v["y"].as_str().unwrap()).unwrap(), (33..=64u8).collect::<Vec<_>>());
        assert!(jwk(&point[1..]).is_err());
        // The thumbprint is SHA-256 of exactly that text.
        assert_eq!(b64::decode(&thumbprint(&j)).unwrap(), digest(&SHA256, j.as_bytes()).as_ref());
        // DNS-01: base64url(SHA-256("token.thumbprint")), 43 characters.
        let v = dns01_value("evaGxfADs6pSRb2LAv9IZf17Dt3juxGJ-PCt92wr-oA", "NzbLsXh8uDCcd-6MNwXF4W_7noWXFZAfHkxZsRGC9Xs");
        assert_eq!(v.len(), 43);
        assert_eq!(b64::decode(&v).unwrap(), digest(&SHA256, b"evaGxfADs6pSRb2LAv9IZf17Dt3juxGJ-PCt92wr-oA.NzbLsXh8uDCcd-6MNwXF4W_7noWXFZAfHkxZsRGC9Xs").as_ref());
    }

    #[test]
    fn requests_are_flattened_jws() {
        let p = protected("n0nce", "https://acme.example/new-order", &KeyId::Kid("https://acme.example/acct/1".into()));
        let header: serde_json::Value = serde_json::from_slice(&b64::decode(&p).unwrap()).unwrap();
        assert_eq!(header, serde_json::json!({"alg": "ES256", "kid": "https://acme.example/acct/1", "nonce": "n0nce", "url": "https://acme.example/new-order"}));
        let with_jwk = protected("n", "u", &KeyId::Jwk(r#"{"crv":"P-256","kty":"EC","x":"a","y":"b"}"#.into()));
        let header: serde_json::Value = serde_json::from_slice(&b64::decode(&with_jwk).unwrap()).unwrap();
        assert_eq!(header["jwk"]["kty"], "EC");
        assert_eq!(payload(None), "", "POST-as-GET");
        let body = flattened(&p, &payload(Some(&serde_json::json!({"a": 1}))), &[1, 2, 3]);
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["signature"], "AQID");
        assert_eq!(b64::decode(v["payload"].as_str().unwrap()).unwrap(), br#"{"a":1}"#);
        assert_eq!(signing_input("a", "b"), "a.b");
    }
}
