//! Carries out an [`Order`](crate::core::order::Order)'s requests: signs each POST with the account
//! key (ES256), keeps a nonce at hand, and retries a request the server
//! refuses for a stale nonce.

use crate::core::http::Response;
use crate::core::jose;
use crate::core::order::Request;
use crate::https::Https;
use ring::rand::SystemRandom;
use ring::signature::{EcdsaKeyPair, KeyPair, ECDSA_P256_SHA256_FIXED_SIGNING};
use std::io;

/// An ACME account key (P-256).
pub struct AccountIndex {
    pair: EcdsaKeyPair,
    jwk: String,
    thumbprint: String,
}

impl AccountIndex {
    /// From a PKCS#8 (DER) private key.
    pub fn from_pkcs8(der: &[u8]) -> io::Result<AccountIndex> {
        let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, der, &SystemRandom::new())
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("account key: {e}")))?;
        let jwk = jose::jwk(pair.public_key().as_ref()).map_err(io::Error::other)?;
        let thumbprint = jose::thumbprint(&jwk);
        Ok(AccountIndex { pair, jwk, thumbprint })
    }

    pub fn jwk(&self) -> &str {
        &self.jwk
    }

    pub fn thumbprint(&self) -> &str {
        &self.thumbprint
    }
}

/// Attempts at one request when the server keeps refusing its nonce.
const NONCE_ATTEMPTS: usize = 3;

pub struct Client {
    https: Https,
    key: AccountIndex,
    nonce: Option<String>,
    rng: SystemRandom,
}

impl Client {
    pub fn new(https: Https, key: AccountIndex) -> Client {
        Client { https, key, nonce: None, rng: SystemRandom::new() }
    }

    pub fn key(&self) -> &AccountIndex {
        &self.key
    }

    /// A plain GET.
    pub fn get(&self, url: &str) -> io::Result<Response> {
        self.https.request("GET", url, &[], b"")
    }

    /// Makes `req`, returning the server's response (an error status is a
    /// response like any other; only transport failures are errors).
    pub fn send(&mut self, req: &Request) -> io::Result<Response> {
        match req {
            Request::Get { url } => self.get(url),
            Request::Post { url, payload, key, nonce_url, pem } => {
                let accept = if *pem { "application/pem-certificate-chain" } else { "application/json" };
                let mut last = None;
                for _ in 0..NONCE_ATTEMPTS {
                    let nonce = match self.nonce.take() {
                        Some(n) => n,
                        None => {
                            let r = self.https.request("HEAD", nonce_url, &[], b"")?;
                            r.header("replay-nonce").map(String::from).ok_or_else(|| io::Error::other(format!("{nonce_url}: no Replay-Nonce")))?
                        }
                    };
                    let protected = jose::protected(&nonce, url, key);
                    let body = jose::payload(payload.as_ref());
                    let sig = self
                        .key
                        .pair
                        .sign(&self.rng, jose::signing_input(&protected, &body).as_bytes())
                        .map_err(|_| io::Error::other("signing failed"))?;
                    let jws = jose::flattened(&protected, &body, sig.as_ref());
                    let r = self.https.request("POST", url, &[("Content-Type", "application/jose+json"), ("Accept", accept)], jws.as_bytes())?;
                    self.nonce = r.header("replay-nonce").map(String::from);
                    let bad_nonce = r.status == 400 && String::from_utf8_lossy(&r.body).contains("urn:ietf:params:acme:error:badNonce");
                    if !bad_nonce {
                        return Ok(r);
                    }
                    last = Some(r);
                }
                Ok(last.expect("at least one attempt"))
            }
        }
    }
}
