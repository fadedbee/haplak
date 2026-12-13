//! One ACME order (RFC 8555 section 7) as a state machine: it says which
//! request to make next, and is fed the responses.  The caller does the
//! HTTPS, the signing and the nonces, publishes the DNS-01 records when
//! asked, and waits when asked; this module decides everything else.
//!
//! The steps: fetch the directory; find or create the account (the same
//! key always finds the same account); create the order; fetch each
//! authorisation and work out its DNS-01 record; have the records
//! published; tell the server to validate; poll until the order is ready;
//! finalise it with the CSR; poll until it is valid; download the chain.
//! When the order fails, the authorisations are fetched once more so that
//! the failure names what went wrong (such as "no TXT record found").

use super::http::Response;
use super::jose::{dns01_value, KeyId};
use super::names::challenge_name;
use serde_json::{json, Value};

/// How long an order may take, from the first validation, before it is
/// given up.
pub const POLL_LIMIT_S: i64 = 300;
/// Polling intervals are clamped to this range, in seconds.
const POLL_MIN_S: u64 = 1;
const POLL_MAX_S: u64 = 10;

/// The URLs of the server's directory that are used.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Directory {
    pub new_nonce: String,
    pub new_account: String,
    pub new_order: String,
    /// ACME Renewal Information (RFC 9773), when offered.
    pub renewal_info: Option<String>,
}

pub fn parse_directory(body: &[u8]) -> Result<Directory, String> {
    let v: Value = serde_json::from_slice(body).map_err(|e| format!("directory: {e}"))?;
    let url = |k: &str| v.get(k).and_then(Value::as_str).map(String::from);
    let need = |k: &str| url(k).ok_or_else(|| format!("directory: no {k}"));
    Ok(Directory { new_nonce: need("newNonce")?, new_account: need("newAccount")?, new_order: need("newOrder")?, renewal_info: url("renewalInfo") })
}

/// A request for the caller to make.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    /// A plain GET.
    Get { url: String },
    /// A signed POST (a POST-as-GET when `payload` is `None`), identifying
    /// the key by `key`, with a nonce from `nonce_url` if none is at hand.
    /// `pem`: ask for a PEM certificate chain.
    Post { url: String, payload: Option<Value>, key: KeyId, nonce_url: String, pem: bool },
}

/// What the caller must do next.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// Make the request and pass its response to [`Order::on_response`].
    Send(Request),
    /// Have every node's DNS serve these TXT records (name, value), then
    /// call [`Order::on_published`].
    Publish(Vec<(String, String)>),
    /// Wait this many seconds, then call [`Order::on_waited`].
    Wait(u64),
    /// The certificate chain, PEM-encoded, the leaf first.
    Done(String),
    Failed(String),
}

/// What an order is for.
#[derive(Clone, Debug)]
pub struct Params {
    pub directory: String,
    /// The certificate's names.
    pub names: Vec<String>,
    /// The cluster's zone, where the challenges are published.
    pub zone: String,
    /// `mailto:` URLs for the account.
    pub contact: Vec<String>,
    /// The account key as a JWK, and its thumbprint.
    pub jwk: String,
    pub thumbprint: String,
    /// The CSR, DER-encoded, for the new certificate key.
    pub csr_der: Vec<u8>,
    /// The ARI identifier of the certificate this one replaces.
    pub replaces: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Directory,
    Account,
    NewOrder,
    Authz(usize),
    Publishing,
    Respond(usize),
    PollReady,
    Finalize,
    PollValid,
    Download,
    Explain(usize),
    Finished,
}

/// A challenge to answer.
#[derive(Clone, Debug)]
struct Challenge {
    url: String,
    name: String,
    value: String,
}

pub struct Order {
    p: Params,
    state: State,
    dir: Option<Directory>,
    kid: Option<String>,
    order_url: String,
    authzs: Vec<String>,
    finalize: String,
    challenges: Vec<Challenge>,
    deadline: i64,
    /// Why the order failed, while the authorisations are fetched to explain it.
    failure: String,
    problems: Vec<String>,
}

fn problem(what: &str, r: &Response) -> String {
    let v: Value = serde_json::from_slice(&r.body).unwrap_or(Value::Null);
    let kind = v.get("type").and_then(Value::as_str).unwrap_or("").trim_start_matches("urn:ietf:params:acme:error:");
    let detail = v.get("detail").and_then(Value::as_str).unwrap_or("");
    format!("{what}: HTTP {}{}{}", r.status, if kind.is_empty() { String::new() } else { format!(" {kind}") }, if detail.is_empty() { String::new() } else { format!(": {detail}") })
}

fn body(r: &Response) -> Value {
    serde_json::from_slice(&r.body).unwrap_or(Value::Null)
}

fn status_of(v: &Value) -> &str {
    v.get("status").and_then(Value::as_str).unwrap_or("")
}

impl Order {
    /// A new order, and its first action (fetching the directory).
    pub fn new(p: Params, now: i64) -> (Order, Action) {
        let url = p.directory.clone();
        let o = Order {
            p,
            state: State::Directory,
            dir: None,
            kid: None,
            order_url: String::new(),
            authzs: Vec::new(),
            finalize: String::new(),
            challenges: Vec::new(),
            deadline: now + POLL_LIMIT_S,
            failure: String::new(),
            problems: Vec::new(),
        };
        (o, Action::Send(Request::Get { url }))
    }

    /// The directory, once fetched.
    pub fn directory(&self) -> Option<&Directory> {
        self.dir.as_ref()
    }

    fn post(&self, url: &str, payload: Option<Value>) -> Action {
        let dir = self.dir.as_ref().expect("the directory comes first");
        let key = match &self.kid {
            Some(kid) => KeyId::Kid(kid.clone()),
            None => KeyId::Jwk(self.p.jwk.clone()),
        };
        Action::Send(Request::Post { url: url.into(), payload, key, nonce_url: dir.new_nonce.clone(), pem: self.state == State::Download })
    }

    fn go(&mut self, state: State, url: &str, payload: Option<Value>) -> Action {
        self.state = state;
        self.post(url, payload)
    }

    fn fail(&mut self, why: String) -> Action {
        self.state = State::Finished;
        Action::Failed(why)
    }

    /// The server rejected the order: fetch the authorisations to say why.
    fn explain(&mut self, why: String) -> Action {
        self.failure = why;
        if self.authzs.is_empty() {
            let why = std::mem::take(&mut self.failure);
            return self.fail(why);
        }
        let url = self.authzs[0].clone();
        self.go(State::Explain(0), &url, None)
    }

    fn wait(&mut self, r: &Response, now: i64) -> Action {
        if now >= self.deadline {
            return self.explain(format!("the order was not done within {POLL_LIMIT_S} s"));
        }
        Action::Wait(r.retry_after(now).unwrap_or(POLL_MIN_S).clamp(POLL_MIN_S, POLL_MAX_S))
    }

    /// The response to the last [`Action::Send`].
    pub fn on_response(&mut self, r: Response, now: i64) -> Action {
        let ok = (200..300).contains(&r.status);
        match self.state {
            State::Directory => {
                if !ok {
                    return self.fail(problem("fetching the directory", &r));
                }
                match parse_directory(&r.body) {
                    Ok(d) => {
                        let url = d.new_account.clone();
                        self.dir = Some(d);
                        self.go(State::Account, &url, Some(json!({"termsOfServiceAgreed": true, "contact": self.p.contact})))
                    }
                    Err(e) => self.fail(e),
                }
            }
            State::Account => {
                let Some(kid) = r.header("location").filter(|_| ok) else { return self.fail(problem("creating the account", &r)) };
                self.kid = Some(kid.to_string());
                self.new_order()
            }
            State::NewOrder => {
                if !ok && self.p.replaces.take().is_some() {
                    // The server would not take this as a replacement (it
                    // may already have been replaced): order afresh.
                    return self.new_order();
                }
                let Some(url) = r.header("location").filter(|_| ok) else { return self.fail(problem("creating the order", &r)) };
                self.order_url = url.to_string();
                let v = body(&r);
                self.authzs = v.get("authorizations").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(String::from).collect();
                self.finalize = v.get("finalize").and_then(Value::as_str).unwrap_or_default().to_string();
                match status_of(&v) {
                    "ready" => self.finalise(),
                    "pending" if !self.authzs.is_empty() => {
                        let url = self.authzs[0].clone();
                        self.go(State::Authz(0), &url, None)
                    }
                    s => self.fail(format!("the new order is {s:?}")),
                }
            }
            State::Authz(i) => {
                if !ok {
                    return self.fail(problem("fetching an authorisation", &r));
                }
                let v = body(&r);
                match status_of(&v) {
                    "valid" => {}
                    "pending" => {
                        let ident = v.pointer("/identifier/value").and_then(Value::as_str).unwrap_or_default();
                        let ch = v.get("challenges").and_then(Value::as_array).into_iter().flatten().find(|c| c.get("type").and_then(Value::as_str) == Some("dns-01"));
                        let (Some(url), Some(token)) = (ch.and_then(|c| c.get("url")?.as_str()), ch.and_then(|c| c.get("token")?.as_str())) else {
                            return self.fail(format!("no dns-01 challenge offered for {ident}"));
                        };
                        let value = dns01_value(token, &self.p.thumbprint);
                        self.challenges.push(Challenge { url: url.into(), name: challenge_name(ident, &self.p.zone), value });
                    }
                    s => return self.fail(format!("the authorisation for {} is {s:?}", v.pointer("/identifier/value").and_then(Value::as_str).unwrap_or("?"))),
                }
                if i + 1 < self.authzs.len() {
                    let url = self.authzs[i + 1].clone();
                    return self.go(State::Authz(i + 1), &url, None);
                }
                if self.challenges.is_empty() {
                    return self.poll(State::PollReady, now);
                }
                self.state = State::Publishing;
                Action::Publish(self.records())
            }
            State::Respond(i) => {
                if !ok {
                    return self.explain(problem("answering a challenge", &r));
                }
                match self.challenges.get(i + 1) {
                    Some(c) => {
                        let url = c.url.clone();
                        self.go(State::Respond(i + 1), &url, Some(json!({})))
                    }
                    None => self.poll(State::PollReady, now),
                }
            }
            State::PollReady | State::PollValid => {
                if !ok {
                    return self.fail(problem("polling the order", &r));
                }
                let v = body(&r);
                match (status_of(&v), self.state) {
                    ("ready", State::PollReady) => self.finalise(),
                    ("valid", _) => match v.get("certificate").and_then(Value::as_str) {
                        Some(url) => {
                            let url = url.to_string();
                            self.go(State::Download, &url, None)
                        }
                        None => self.fail("the valid order has no certificate".into()),
                    },
                    ("pending" | "processing", _) => self.wait(&r, now),
                    (s, _) => self.explain(format!("the order is {s:?}")),
                }
            }
            State::Finalize => {
                if !ok {
                    return self.explain(problem("finalising the order", &r));
                }
                self.state = State::PollValid;
                // The response is the order; it may already be valid.
                self.on_response(r, now)
            }
            State::Download => {
                if !ok {
                    return self.fail(problem("downloading the certificate", &r));
                }
                self.state = State::Finished;
                match String::from_utf8(r.body) {
                    Ok(pem) if pem.contains("-----BEGIN CERTIFICATE-----") => Action::Done(pem),
                    _ => Action::Failed("the certificate download is not a PEM chain".into()),
                }
            }
            State::Explain(i) => {
                let v = body(&r);
                for c in v.get("challenges").and_then(Value::as_array).into_iter().flatten() {
                    if let Some(e) = c.get("error") {
                        let ident = v.pointer("/identifier/value").and_then(Value::as_str).unwrap_or("?");
                        let detail = e.get("detail").and_then(Value::as_str).unwrap_or("failed");
                        self.problems.push(format!("{ident}: {detail}"));
                    }
                }
                if i + 1 < self.authzs.len() {
                    let url = self.authzs[i + 1].clone();
                    return self.go(State::Explain(i + 1), &url, None);
                }
                let mut why = std::mem::take(&mut self.failure);
                if !self.problems.is_empty() {
                    why = format!("{why} ({})", self.problems.join("; "));
                }
                self.fail(why)
            }
            State::Publishing | State::Finished => self.fail("a response arrived when none was expected".into()),
        }
    }

    fn new_order(&mut self) -> Action {
        let ids: Vec<Value> = self.p.names.iter().map(|n| json!({"type": "dns", "value": n})).collect();
        let mut payload = json!({"identifiers": ids});
        if let Some(r) = &self.p.replaces {
            payload["replaces"] = json!(r);
        }
        let url = self.dir.as_ref().expect("directory").new_order.clone();
        self.go(State::NewOrder, &url, Some(payload))
    }

    fn finalise(&mut self) -> Action {
        let url = self.finalize.clone();
        let csr = super::b64::encode(&self.p.csr_der);
        self.go(State::Finalize, &url, Some(json!({"csr": csr})))
    }

    fn poll(&mut self, state: State, now: i64) -> Action {
        self.deadline = now + POLL_LIMIT_S;
        let url = self.order_url.clone();
        self.go(state, &url, None)
    }

    /// The records are served everywhere: ask the server to validate.
    pub fn on_published(&mut self) -> Action {
        if self.state != State::Publishing {
            return self.fail("publishing was not asked for".into());
        }
        let url = self.challenges[0].url.clone();
        self.go(State::Respond(0), &url, Some(json!({})))
    }

    /// The wait is over: poll again.
    pub fn on_waited(&mut self) -> Action {
        let url = self.order_url.clone();
        self.post(&url, None)
    }

    /// The DNS-01 records of this order (name, value).
    pub fn records(&self) -> Vec<(String, String)> {
        self.challenges.iter().map(|c| (c.name.clone(), c.value.clone())).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resp(status: u16, headers: &[(&str, &str)], body: &str) -> Response {
        Response { status, headers: headers.iter().map(|(k, v)| (k.to_ascii_lowercase(), v.to_string())).collect(), body: body.as_bytes().to_vec() }
    }

    fn params(replaces: Option<&str>) -> Params {
        Params {
            directory: "https://acme.test/dir".into(),
            names: vec!["www.cluster.example.com".into(), "*.other.org".into()],
            zone: "cluster.example.com".into(),
            contact: vec!["mailto:ops@example.org".into()],
            jwk: r#"{"crv":"P-256","kty":"EC","x":"x","y":"y"}"#.into(),
            thumbprint: "thumb".into(),
            csr_der: vec![1, 2, 3],
            replaces: replaces.map(String::from),
        }
    }

    const DIR: &str = r#"{"newNonce":"https://acme.test/nonce","newAccount":"https://acme.test/acct","newOrder":"https://acme.test/order","renewalInfo":"https://acme.test/ari"}"#;

    fn post_url(a: &Action) -> (&str, Option<&Value>, &KeyId) {
        match a {
            Action::Send(Request::Post { url, payload, key, nonce_url, .. }) => {
                assert_eq!(nonce_url, "https://acme.test/nonce");
                (url, payload.as_ref(), key)
            }
            other => panic!("expected a POST, got {other:?}"),
        }
    }

    fn authz(ident: &str, wildcard: bool, status: &str, token: &str) -> String {
        format!(r#"{{"identifier":{{"type":"dns","value":"{ident}"}},"wildcard":{wildcard},"status":"{status}","challenges":[{{"type":"http-01","url":"https://acme.test/ch/h","token":"t"}},{{"type":"dns-01","url":"https://acme.test/ch/{token}","token":"{token}"}}]}}"#)
    }

    #[test]
    fn a_whole_order() {
        let (mut o, a) = Order::new(params(Some("aki.serial")), 0);
        assert_eq!(a, Action::Send(Request::Get { url: "https://acme.test/dir".into() }));
        let a = o.on_response(resp(200, &[], DIR), 0);
        let (url, payload, key) = post_url(&a);
        assert_eq!((url, payload.unwrap()["termsOfServiceAgreed"].as_bool()), ("https://acme.test/acct", Some(true)));
        assert!(matches!(key, KeyId::Jwk(_)), "the account is found by its key");
        assert_eq!(o.directory().unwrap().renewal_info.as_deref(), Some("https://acme.test/ari"));
        let a = o.on_response(resp(200, &[("Location", "https://acme.test/acct/7")], "{}"), 0);
        let (url, payload, key) = post_url(&a);
        assert_eq!(url, "https://acme.test/order");
        assert_eq!(key, &KeyId::Kid("https://acme.test/acct/7".into()));
        assert_eq!(payload.unwrap()["identifiers"][1]["value"], "*.other.org");
        assert_eq!(payload.unwrap()["replaces"], "aki.serial");
        let order = r#"{"status":"pending","authorizations":["https://acme.test/az/1","https://acme.test/az/2","https://acme.test/az/3"],"finalize":"https://acme.test/fin"}"#;
        let a = o.on_response(resp(201, &[("Location", "https://acme.test/o/1")], order), 0);
        assert_eq!(post_url(&a).0, "https://acme.test/az/1");
        // One authorisation is already valid (reused); two need challenges.
        let a = o.on_response(resp(200, &[], &authz("www.cluster.example.com", false, "valid", "a")), 0);
        let a = { assert_eq!(post_url(&a).0, "https://acme.test/az/2"); o.on_response(resp(200, &[], &authz("www.cluster.example.com", false, "pending", "tok2")), 0) };
        let a = { assert_eq!(post_url(&a).0, "https://acme.test/az/3"); o.on_response(resp(200, &[], &authz("other.org", true, "pending", "tok3")), 0) };
        let Action::Publish(records) = a else { panic!("{a:?}") };
        assert_eq!(records, vec![
            ("_acme-challenge.www.cluster.example.com".to_string(), dns01_value("tok2", "thumb")),
            ("_acme-challenge.other.org.cluster.example.com".to_string(), dns01_value("tok3", "thumb")),
        ]);
        let a = o.on_published();
        assert_eq!(post_url(&a), ("https://acme.test/ch/tok2", Some(&json!({})), &KeyId::Kid("https://acme.test/acct/7".into())));
        let a = o.on_response(resp(200, &[], r#"{"status":"pending"}"#), 1);
        assert_eq!(post_url(&a).0, "https://acme.test/ch/tok3");
        let a = o.on_response(resp(200, &[], r#"{"status":"pending"}"#), 1);
        assert_eq!(post_url(&a), ("https://acme.test/o/1", None, &KeyId::Kid("https://acme.test/acct/7".into())), "POST-as-GET the order");
        assert_eq!(o.on_response(resp(200, &[("Retry-After", "3")], r#"{"status":"pending"}"#), 2), Action::Wait(3));
        assert_eq!(post_url(&o.on_waited()).0, "https://acme.test/o/1");
        let a = o.on_response(resp(200, &[], r#"{"status":"ready","finalize":"https://acme.test/fin"}"#), 5);
        let (url, payload, _) = post_url(&a);
        assert_eq!((url, payload.unwrap()["csr"].as_str()), ("https://acme.test/fin", Some("AQID")));
        assert_eq!(o.on_response(resp(200, &[("Retry-After", "60")], r#"{"status":"processing"}"#), 6), Action::Wait(10), "clamped");
        o.on_waited();
        let a = o.on_response(resp(200, &[], r#"{"status":"valid","certificate":"https://acme.test/cert/1"}"#), 16);
        let Action::Send(Request::Post { url, pem: true, payload: None, .. }) = a else { panic!("{a:?}") };
        assert_eq!(url, "https://acme.test/cert/1");
        let pem = "-----BEGIN CERTIFICATE-----\nMIIB\n-----END CERTIFICATE-----\n";
        assert_eq!(o.on_response(resp(200, &[], pem), 16), Action::Done(pem.into()));
    }

    #[test]
    fn a_failed_validation_says_why() {
        let (mut o, _) = Order::new(params(None), 0);
        o.on_response(resp(200, &[], DIR), 0);
        o.on_response(resp(201, &[("Location", "https://acme.test/acct/7")], "{}"), 0);
        let order = r#"{"status":"pending","authorizations":["https://acme.test/az/1"],"finalize":"https://acme.test/fin"}"#;
        o.on_response(resp(201, &[("Location", "https://acme.test/o/1")], order), 0);
        assert!(matches!(o.on_response(resp(200, &[], &authz("www.cluster.example.com", false, "pending", "t")), 0), Action::Publish(_)));
        o.on_published();
        o.on_response(resp(200, &[], "{}"), 0);
        let a = o.on_response(resp(200, &[], r#"{"status":"invalid"}"#), 1);
        assert_eq!(post_url(&a).0, "https://acme.test/az/1", "the authorisation is fetched to explain");
        let failed = r#"{"identifier":{"type":"dns","value":"www.cluster.example.com"},"status":"invalid","challenges":[{"type":"dns-01","status":"invalid","error":{"type":"urn:ietf:params:acme:error:unauthorized","detail":"No TXT record found"}}]}"#;
        assert_eq!(o.on_response(resp(200, &[], failed), 1), Action::Failed("the order is \"invalid\" (www.cluster.example.com: No TXT record found)".into()));
    }

    #[test]
    fn errors_and_a_refused_replacement() {
        let (mut o, _) = Order::new(params(Some("old")), 0);
        o.on_response(resp(200, &[], DIR), 0);
        o.on_response(resp(201, &[("Location", "https://acme.test/acct/7")], "{}"), 0);
        let a = o.on_response(resp(409, &[], r#"{"type":"urn:ietf:params:acme:error:alreadyReplaced"}"#), 0);
        let (url, payload, _) = post_url(&a);
        assert_eq!(url, "https://acme.test/order");
        assert!(payload.unwrap().get("replaces").is_none(), "ordered afresh");
        let limited = r#"{"type":"urn:ietf:params:acme:error:rateLimited","detail":"too many certificates"}"#;
        assert_eq!(o.on_response(resp(429, &[], limited), 0), Action::Failed("creating the order: HTTP 429 rateLimited: too many certificates".into()));
        let (mut o, _) = Order::new(params(None), 0);
        assert!(matches!(o.on_response(resp(200, &[], "{}"), 0), Action::Failed(e) if e.contains("newNonce")));
        // An order that never becomes ready is given up.
        let (mut o, _) = Order::new(params(None), 0);
        o.on_response(resp(200, &[], DIR), 0);
        o.on_response(resp(201, &[("Location", "https://acme.test/acct/7")], "{}"), 0);
        o.on_response(resp(201, &[("Location", "https://acme.test/o/1")], r#"{"status":"pending","authorizations":["https://acme.test/az/1"],"finalize":"f"}"#), 0);
        o.on_response(resp(200, &[], &authz("www.cluster.example.com", false, "valid", "t")), 0);
        let a = o.on_response(resp(200, &[], r#"{"status":"processing"}"#), POLL_LIMIT_S + 1);
        assert!(matches!(a, Action::Send(_)), "explaining: {a:?}");
        assert!(matches!(o.on_response(resp(200, &[], "{}"), POLL_LIMIT_S + 1), Action::Failed(e) if e.contains("not done within")));
    }
}
