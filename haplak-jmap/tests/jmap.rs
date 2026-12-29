//! JMAP over HTTP and WebSocket, with an account kept in memory: through raw requests, and
//! through Stalwart's jmap-client, a client we didn't write.

use axum::Router;
use axum::body::{Body, Bytes};
use axum::http::{HeaderMap, Request, StatusCode, header};
use axum::http::request::Parts;
use base64::Engine;
use haplak_jmap::pure::session::Who;
use haplak_jmap::{Changes, Config, Identity, Kind, MailboxInfo, Meta, Problem, Quota, Refused, Server, SetError, Store, Submitted, Vacation};
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::watch;
use tower::ServiceExt;

const USER: &str = "ann@example.test";
const OTHER: &str = "bob@example.test";
const PASSWORD: &str = "kgpa-tyvp";
const ROLES: [(&str, &str); 6] = [("INBOX", "inbox"), ("Drafts", "drafts"), ("Sent", "sent"), ("Archive", "archive"), ("Junk", "junk"), ("Trash", "trash")];

struct Box_ {
    id: u64,
    path: String,
    role: Option<&'static str>,
    made: u64,
    modseq: u64,
}

struct Mail {
    id: u64,
    mailbox: u64,
    keywords: BTreeSet<String>,
    raw: Vec<u8>,
    thread: u64,
    message_id: Option<String>,
    made: u64,
    modseq: u64,
}

#[derive(Default)]
struct Data {
    modseq: u64,
    next: u64,
    boxes: Vec<Box_>,
    gone_boxes: Vec<(u64, u64)>,
    mails: Vec<Mail>,
    gone_mails: Vec<(u64, u64, u64)>,
    uploads: HashMap<String, Vec<u8>>,
    sent: Vec<(String, Vec<String>, Vec<u8>)>,
    revoked: bool,
    vacation: Vacation,
}

impl Data {
    fn new() -> Data {
        let mut d = Data::default();
        for (name, role) in ROLES {
            d.next += 1;
            d.boxes.push(Box_ { id: d.next, path: name.into(), role: Some(role), made: 0, modseq: 0 });
        }
        d
    }

    fn mailbox(&self, id: &str) -> Option<&Box_> {
        let n: u64 = id.strip_prefix('M')?.parse().ok()?;
        self.boxes.iter().find(|b| b.id == n)
    }

    fn meta(&self, m: &Mail) -> Meta {
        Meta { id: format!("E{}", m.id), blob_id: format!("B{}", m.id), thread_id: format!("T{}", m.thread), mailbox_id: format!("M{}", m.mailbox), keywords: m.keywords.clone(), size: m.raw.len() as u64, received_at: 1_797_574_689 + m.id as i64 }
    }

    fn mail(&mut self, id: &str) -> Option<&mut Mail> {
        let n: u64 = id.strip_prefix('E')?.parse().ok()?;
        self.mails.iter_mut().find(|m| m.id == n)
    }
}

#[derive(Clone)]
struct Mem {
    data: Arc<Mutex<Data>>,
    tell: Arc<watch::Sender<u64>>,
}

impl Mem {
    fn new() -> Mem {
        Mem { data: Arc::new(Mutex::new(Data::new())), tell: Arc::new(watch::channel(0).0) }
    }

    /// Changes the account, moving its modseq on.
    fn change<T>(&self, f: impl FnOnce(&mut Data, u64) -> T) -> T {
        let mut d = self.data.lock().unwrap();
        d.modseq += 1;
        let modseq = d.modseq;
        let t = f(&mut d, modseq);
        self.tell.send_replace(modseq);
        t
    }

    /// Delivers a message to the inbox, as mail from elsewhere would come.
    fn deliver(&self, raw: &str) -> String {
        let raw = raw.replace('\n', "\r\n").into_bytes();
        self.change(|d, modseq| add(d, modseq, raw, 1, BTreeSet::new()).id)
    }
}

fn add(d: &mut Data, modseq: u64, raw: Vec<u8>, mailbox: u64, keywords: BTreeSet<String>) -> Meta {
    d.next += 1;
    let id = d.next;
    let parsed = haplak_jmap::pure::email::parse(&raw);
    let message_id = parsed.as_ref().and_then(|p| p.message_id()).map(String::from);
    let replying = parsed.as_ref().and_then(|p| p.in_reply_to()).and_then(|r| r.first().map(String::from));
    let thread = replying.and_then(|r| d.mails.iter().find(|m| m.message_id.as_deref() == Some(&r))).map_or(id, |m| m.thread);
    d.mails.push(Mail { id, mailbox, keywords, raw, thread, message_id, made: modseq, modseq });
    let m = d.mails.last().unwrap();
    d.meta(m)
}

struct MemStore {
    /// Ann's account, which has the mail, or another.
    account: &'static str,
    mem: Mem,
    seen: watch::Receiver<u64>,
}

impl Server for Mem {
    type Store = MemStore;

    async fn login(&self, _: &Parts, username: &str, password: &str) -> Result<MemStore, Refused> {
        let account = if username == OTHER { "A2" } else { "A1" };
        if ![USER, OTHER].contains(&username) || password != PASSWORD || self.data.lock().unwrap().revoked {
            return Err(Refused::Wrong);
        }
        Ok(MemStore { account, mem: self.clone(), seen: self.tell.subscribe() })
    }
}

fn since(since: &str, now: u64) -> Result<u64, Problem> {
    since.parse::<u64>().ok().filter(|s| *s <= now).ok_or(Problem::CannotCalculateChanges)
}

impl Store for MemStore {
    fn who(&self) -> Who {
        let name = if self.account == "A1" { USER } else { OTHER };
        Who { username: name.into(), account_id: self.account.into(), account_name: name.into() }
    }

    async fn state(&mut self) -> Result<String, Problem> {
        Ok(self.mem.data.lock().unwrap().modseq.to_string())
    }

    async fn mailboxes(&mut self) -> Result<Vec<MailboxInfo>, Problem> {
        let d = self.mem.data.lock().unwrap();
        Ok(d.boxes
            .iter()
            .map(|b| {
                let (parent, name) = b.path.rsplit_once('/').map_or((None, b.path.as_str()), |(p, n)| (Some(p), n));
                let parent = parent.and_then(|p| d.boxes.iter().find(|x| x.path == p)).map(|p| format!("M{}", p.id));
                let inside: Vec<&Mail> = d.mails.iter().filter(|m| m.mailbox == b.id).collect();
                let unread = inside.iter().filter(|m| !m.keywords.contains("$seen")).count() as u32;
                MailboxInfo {
                    id: format!("M{}", b.id),
                    name: name.into(),
                    parent_id: parent,
                    role: b.role.map(String::from),
                    sort_order: if b.role.is_some() { 1 } else { 10 },
                    total_emails: inside.len() as u32,
                    unread_emails: unread,
                    total_threads: inside.len() as u32,
                    unread_threads: unread,
                    may_delete: b.role.is_none(),
                    may_rename: b.role != Some("inbox"),
                }
            })
            .collect())
    }

    async fn changes(&mut self, kind: Kind, from: &str, _: usize) -> Result<Changes, Problem> {
        let d = self.mem.data.lock().unwrap();
        let s = since(from, d.modseq)?;
        let mut c = Changes { new_state: d.modseq.to_string(), ..Changes::default() };
        match kind {
            Kind::Mailbox => {
                c.created = d.boxes.iter().filter(|b| b.made > s).map(|b| format!("M{}", b.id)).collect();
                c.updated = d.boxes.iter().filter(|b| b.made <= s && b.modseq > s).map(|b| format!("M{}", b.id)).collect();
                c.destroyed = d.gone_boxes.iter().filter(|g| g.1 > s).map(|g| format!("M{}", g.0)).collect();
            }
            Kind::Email => {
                c.created = d.mails.iter().filter(|m| m.made > s).map(|m| format!("E{}", m.id)).collect();
                c.updated = d.mails.iter().filter(|m| m.made <= s && m.modseq > s).map(|m| format!("E{}", m.id)).collect();
                c.destroyed = d.gone_mails.iter().filter(|g| g.1 > s).map(|g| format!("E{}", g.0)).collect();
            }
            Kind::Thread => {
                let mut threads: BTreeSet<u64> = d.mails.iter().filter(|m| m.modseq > s).map(|m| m.thread).collect();
                threads.extend(d.gone_mails.iter().filter(|g| g.1 > s).map(|g| g.2));
                for t in threads {
                    let members: Vec<&Mail> = d.mails.iter().filter(|m| m.thread == t).collect();
                    if members.is_empty() {
                        c.destroyed.push(format!("T{t}"));
                    } else if members.iter().all(|m| m.made > s) {
                        c.created.push(format!("T{t}"));
                    } else {
                        c.updated.push(format!("T{t}"));
                    }
                }
            }
            _ => {}
        }
        Ok(c)
    }

    async fn create_mailbox(&mut self, name: &str, parent: Option<&str>) -> Result<String, SetError> {
        let parent_path = match parent {
            Some(p) => Some(self.mem.data.lock().unwrap().mailbox(p).map(|b| b.path.clone()).ok_or_else(|| SetError::invalid_properties(&["parentId"], "No such mailbox"))?),
            None => None,
        };
        let path = parent_path.map_or(name.to_string(), |p| format!("{p}/{name}"));
        if self.mem.data.lock().unwrap().boxes.iter().any(|b| b.path == path) {
            return Err(SetError::new("alreadyExists", "There is one of that name"));
        }
        Ok(self.mem.change(|d, modseq| {
            d.next += 1;
            d.boxes.push(Box_ { id: d.next, path, role: None, made: modseq, modseq });
            format!("M{}", d.next)
        }))
    }

    async fn update_mailbox(&mut self, id: &str, name: &str, parent: Option<&str>) -> Result<(), SetError> {
        let d = self.mem.data.lock().unwrap();
        let b = d.mailbox(id).ok_or_else(SetError::not_found)?;
        let n = b.id;
        let parent = parent.map(|p| d.mailbox(p).map(|b| b.path.clone()).ok_or_else(|| SetError::invalid_properties(&["parentId"], "No such mailbox"))).transpose()?;
        let path = parent.map_or(name.to_string(), |p| format!("{p}/{name}"));
        drop(d);
        self.mem.change(|d, modseq| {
            let b = d.boxes.iter_mut().find(|b| b.id == n).unwrap();
            (b.path, b.modseq) = (path, modseq);
        });
        Ok(())
    }

    async fn destroy_mailbox(&mut self, id: &str, with_emails: bool) -> Result<(), SetError> {
        let d = self.mem.data.lock().unwrap();
        let b = d.mailbox(id).ok_or_else(SetError::not_found)?;
        if b.role.is_some() {
            return Err(SetError::forbidden("The account's own mailboxes stay"));
        }
        let n = b.id;
        if !with_emails && d.mails.iter().any(|m| m.mailbox == n) {
            return Err(SetError::new("mailboxHasEmail", "It has emails in it"));
        }
        drop(d);
        self.mem.change(|d, modseq| {
            d.boxes.retain(|b| b.id != n);
            d.gone_boxes.push((n, modseq));
            let gone: Vec<(u64, u64, u64)> = d.mails.iter().filter(|m| m.mailbox == n).map(|m| (m.id, modseq, m.thread)).collect();
            d.mails.retain(|m| m.mailbox != n);
            d.gone_mails.extend(gone);
        });
        Ok(())
    }

    async fn emails(&mut self, mailbox: Option<&str>) -> Result<Vec<Meta>, Problem> {
        let d = self.mem.data.lock().unwrap();
        Ok(d.mails.iter().map(|m| d.meta(m)).filter(|m| mailbox.is_none_or(|b| m.mailbox_id == b)).collect())
    }

    async fn email(&mut self, ids: &[String]) -> Result<Vec<Meta>, Problem> {
        let d = self.mem.data.lock().unwrap();
        Ok(ids.iter().filter_map(|id| d.mails.iter().find(|m| format!("E{}", m.id) == *id).map(|m| d.meta(m))).collect())
    }

    async fn blob(&mut self, id: &str) -> Result<Option<Vec<u8>>, Problem> {
        let d = self.mem.data.lock().unwrap();
        if let Some(n) = id.strip_prefix('B') {
            return Ok(d.mails.iter().find(|m| m.id.to_string() == n).map(|m| m.raw.clone()));
        }
        Ok(d.uploads.get(id).cloned())
    }

    async fn threads(&mut self, ids: &[String]) -> Result<Vec<(String, Vec<String>)>, Problem> {
        let d = self.mem.data.lock().unwrap();
        Ok(ids
            .iter()
            .filter_map(|t| {
                let n: u64 = t.strip_prefix('T')?.parse().ok()?;
                let members: Vec<String> = d.mails.iter().filter(|m| m.thread == n).map(|m| format!("E{}", m.id)).collect();
                (!members.is_empty()).then(|| (t.clone(), members))
            })
            .collect())
    }

    async fn update_email(&mut self, id: &str, keywords: Option<&BTreeSet<String>>, mailbox: Option<&str>) -> Result<(), SetError> {
        let to = match mailbox {
            Some(b) => Some(self.mem.data.lock().unwrap().mailbox(b).map(|b| b.id).ok_or_else(|| SetError::invalid_properties(&["mailboxIds"], "No such mailbox"))?),
            None => None,
        };
        let id = id.to_string();
        self.mem.change(|d, modseq| {
            let m = d.mail(&id).ok_or_else(SetError::not_found)?;
            if let Some(k) = keywords {
                m.keywords = k.clone();
            }
            if let Some(to) = to {
                m.mailbox = to;
            }
            m.modseq = modseq;
            Ok(())
        })
    }

    async fn destroy_email(&mut self, id: &str) -> Result<(), SetError> {
        let id = id.to_string();
        self.mem.change(|d, modseq| {
            let (n, thread) = d.mail(&id).map(|m| (m.id, m.thread)).ok_or_else(SetError::not_found)?;
            d.mails.retain(|m| m.id != n);
            d.gone_mails.push((n, modseq, thread));
            Ok(())
        })
    }

    async fn append(&mut self, raw: Vec<u8>, mailbox: &str, keywords: &BTreeSet<String>) -> Result<Meta, SetError> {
        let n = self.mem.data.lock().unwrap().mailbox(mailbox).map(|b| b.id).ok_or_else(|| SetError::invalid_properties(&["mailboxIds"], "No such mailbox"))?;
        Ok(self.mem.change(|d, modseq| add(d, modseq, raw, n, keywords.clone())))
    }

    async fn upload(&mut self, bytes: Vec<u8>) -> Result<String, Problem> {
        let mut d = self.mem.data.lock().unwrap();
        d.next += 1;
        let id = format!("U{}", d.next);
        d.uploads.insert(id.clone(), bytes);
        Ok(id)
    }

    async fn identities(&mut self) -> Result<Vec<Identity>, Problem> {
        Ok(vec![Identity { id: "I1".into(), name: "Ann".into(), email: USER.into() }])
    }

    async fn submit(&mut self, _: &Identity, _: &Meta, raw: Vec<u8>, from: &str, to: &[String]) -> Result<Submitted, SetError> {
        let mut d = self.mem.data.lock().unwrap();
        d.sent.push((from.into(), to.to_vec(), raw));
        Ok(Submitted { id: format!("S{}", d.sent.len()), send_at: 1_797_574_689 })
    }

    async fn quota(&mut self) -> Result<Quota, Problem> {
        let used = self.mem.data.lock().unwrap().mails.iter().map(|m| m.raw.len() as u64).sum();
        Ok(Quota { used, limit: 1 << 30 })
    }

    async fn vacation(&mut self) -> Result<Vacation, Problem> {
        Ok(self.mem.data.lock().unwrap().vacation.clone())
    }

    async fn set_vacation(&mut self, vacation: Vacation) -> Result<(), SetError> {
        if vacation.from_date.zip(vacation.to_date).is_some_and(|(f, t)| t <= f) {
            return Err(SetError::invalid_properties(&["toDate"], "It ends before it begins"));
        }
        self.mem.change(|d, _| d.vacation = vacation);
        Ok(())
    }

    async fn changed(&mut self) {
        let _ = self.seen.changed().await;
    }

    async fn still(&mut self) -> bool {
        !self.mem.data.lock().unwrap().revoked
    }

    fn now(&self) -> i64 {
        1_797_574_689
    }

    fn unique(&self) -> String {
        "u1234".into()
    }
}

fn basic() -> String {
    basic_as(USER)
}

fn basic_as(user: &str) -> String {
    format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{user}:{PASSWORD}")))
}

fn router(mem: &Mem) -> Router {
    haplak_jmap::routes(Arc::new(mem.clone()), Config { scheme: "http", least_ping: Duration::from_millis(100), check_every: Duration::from_millis(200), wait_for_turn: Duration::from_millis(100), ..Config::default() })
}

async fn http(router: &Router, method: &str, path: &str, auth: bool, body: Vec<u8>) -> (StatusCode, HeaderMap, Bytes) {
    let mut request = Request::builder().method(method).uri(path).header(header::HOST, "mail.example.test");
    if auth {
        request = request.header(header::AUTHORIZATION, basic());
    }
    let response = router.clone().oneshot(request.body(Body::from(body)).unwrap()).await.unwrap();
    let (parts, body) = response.into_parts();
    (parts.status, parts.headers, axum::body::to_bytes(body, usize::MAX).await.unwrap())
}

const USING: [&str; 5] = ["urn:ietf:params:jmap:core", "urn:ietf:params:jmap:mail", "urn:ietf:params:jmap:submission", "urn:ietf:params:jmap:quota", "urn:ietf:params:jmap:vacationresponse"];

/// The method responses to some calls.
async fn jmap(router: &Router, calls: Value) -> Vec<Value> {
    let body = json!({ "using": USING, "methodCalls": calls }).to_string().into_bytes();
    let (status, _, bytes) = http(router, "POST", "/jmap/", true, body).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&bytes));
    let reply: Value = serde_json::from_slice(&bytes).unwrap();
    reply["methodResponses"].as_array().unwrap().clone()
}

/// The arguments of the one response to a call.
async fn one(router: &Router, name: &str, args: Value) -> Value {
    let mut replies = jmap(router, json!([[name, args, "c"]])).await;
    assert_eq!(replies.len(), 1, "{replies:?}");
    let reply = replies.remove(0);
    assert_eq!(reply[0], name, "{reply}");
    reply[1].clone()
}

const BEANS: &str = "From: Bob <bob@sender.example>\nTo: ann@example.test\nSubject: Beans\nMessage-ID: <beans@sender.example>\nDate: Fri, 18 Dec 2026 06:00:00 +0000\nContent-Type: multipart/mixed; boundary=\"b\"\n\n--b\nContent-Type: text/plain\n\nAre the runner beans up yet?\n--b\nContent-Type: image/png; name=beans.png\nContent-Disposition: attachment; filename=beans.png\nContent-Transfer-Encoding: base64\n\niVBORw0KGgo=\n--b--\n";

#[tokio::test]
async fn the_session_says_where_everything_is() {
    let mem = Mem::new();
    let r = router(&mem);
    let (status, headers, _) = http(&r, "GET", "/jmap/session", false, vec![]).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(headers[header::WWW_AUTHENTICATE].to_str().unwrap().starts_with("Basic"));
    let (status, _, _) = http(&r, "GET", "/jmap/session", false, vec![]).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, headers, _) = http(&r, "GET", "/.well-known/jmap", false, vec![]).await;
    assert_eq!((status, headers[header::LOCATION].to_str().unwrap()), (StatusCode::TEMPORARY_REDIRECT, "/jmap/session"));
    let (status, _, body) = http(&r, "GET", "/jmap/session", true, vec![]).await;
    assert_eq!(status, StatusCode::OK);
    let session: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(session["apiUrl"], "http://mail.example.test/jmap/");
    assert_eq!(session["primaryAccounts"]["urn:ietf:params:jmap:mail"], "A1");
    assert_eq!(session["capabilities"]["urn:ietf:params:jmap:websocket"]["url"], "ws://mail.example.test/jmap/ws");
}

#[tokio::test]
async fn requests_that_are_refused() {
    let mem = Mem::new();
    let r = router(&mem);
    let (status, headers, body) = http(&r, "POST", "/jmap/", true, b"{\"using\": [\"urn:x\"], \"methodCalls\": []}".to_vec()).await;
    assert_eq!((status, headers[header::CONTENT_TYPE].to_str().unwrap()), (StatusCode::BAD_REQUEST, "application/problem+json"));
    assert_eq!(serde_json::from_slice::<Value>(&body).unwrap()["type"], "urn:ietf:params:jmap:error:unknownCapability");
    let (status, _, body) = http(&r, "POST", "/jmap/", true, b"not json".to_vec()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(serde_json::from_slice::<Value>(&body).unwrap()["type"], "urn:ietf:params:jmap:error:notJSON");
    let calls: Vec<Value> = (0..40).map(|i| json!(["Core/echo", {}, format!("c{i}")])).collect();
    let (_, _, body) = http(&r, "POST", "/jmap/", true, json!({ "using": USING, "methodCalls": calls }).to_string().into_bytes()).await;
    assert_eq!(serde_json::from_slice::<Value>(&body).unwrap()["limit"], "maxCallsInRequest");

    let replies = jmap(&r, json!([
        ["Core/echo", {"hello": true}, "a"],
        ["Nothing/get", {"accountId": "A1"}, "b"],
        ["Mailbox/get", {"accountId": "A2"}, "c"],
        ["Mailbox/get", {"accountId": "A1", "#ids": {"resultOf": "x", "name": "Mailbox/get", "path": "/ids"}}, "d"],
        ["Mailbox/get", {"accountId": "A1", "properties": ["nothing"]}, "e"],
        ["Email/queryChanges", {"accountId": "A1", "sinceQueryState": "1"}, "f"],
        ["Mailbox/changes", {"accountId": "A1", "sinceState": "99"}, "g"],
        ["Mailbox/set", {"accountId": "A1", "ifInState": "99", "create": {}}, "h"],
    ])).await;
    assert_eq!(replies[0], json!(["Core/echo", {"hello": true}, "a"]));
    let kinds: Vec<&str> = replies[1..].iter().map(|r| r[1]["type"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["unknownMethod", "accountNotFound", "invalidResultReference", "invalidArguments", "cannotCalculateChanges", "cannotCalculateChanges", "stateMismatch"]);
    // Without the capability in `using`, its methods aren't there.
    let body = json!({ "using": ["urn:ietf:params:jmap:core"], "methodCalls": [["Mailbox/get", {"accountId": "A1"}, "a"]] }).to_string().into_bytes();
    let (_, _, body) = http(&r, "POST", "/jmap/", true, body).await;
    assert_eq!(serde_json::from_slice::<Value>(&body).unwrap()["methodResponses"][0][1]["type"], "unknownMethod");
}

/// A request as `user`, whose body never comes to its end.
fn unfinished(router: &Router, user: &str, path: &str) -> tokio::task::JoinHandle<()> {
    let body = Body::from_stream(futures_util::stream::pending::<Result<Bytes, std::io::Error>>());
    let request = Request::post(path).header(header::AUTHORIZATION, basic_as(user)).body(body).unwrap();
    let router = router.clone();
    tokio::spawn(async move { drop(router.oneshot(request).await) })
}

#[tokio::test]
async fn an_account_has_only_so_many_requests_at_once() {
    let mem = Mem::new();
    let r = router(&mem);
    let echo = json!({ "using": USING, "methodCalls": [["Core/echo", {}, "a"]] }).to_string();
    let ask = async |user: &str, path: &str| {
        let request = Request::post(path).header(header::AUTHORIZATION, basic_as(user)).body(Body::from(echo.clone())).unwrap();
        let response = r.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        (status, serde_json::from_slice::<Value>(&body).unwrap()["limit"].as_str().map(String::from))
    };
    for (path, limit, fine) in [("/jmap/", "maxConcurrentRequests", StatusCode::OK), ("/jmap/upload/A1/", "maxConcurrentUpload", StatusCode::CREATED)] {
        let mut waiting: Vec<_> = (0..3).map(|_| unfinished(&r, USER, path)).collect();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(ask(USER, path).await, (fine, None), "a fourth");
        waiting.push(unfinished(&r, USER, path));
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(ask(USER, path).await, (StatusCode::BAD_REQUEST, Some(limit.into())), "a fifth");
        assert_eq!(ask(OTHER, &path.replace("A1", "A2")).await, (fine, None), "another account");
        waiting.pop().unwrap().abort();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(ask(USER, path).await, (fine, None), "once one has ended");
        waiting.iter().for_each(|w| w.abort());
    }
}

#[tokio::test]
async fn a_client_that_stops_ends_its_turn() {
    let mem = Mem::new();
    let limits = haplak_jmap::Limits { max_concurrent_requests: 1, ..Default::default() };
    let r = haplak_jmap::routes(Arc::new(mem.clone()), Config { limits, wait_for_turn: Duration::from_millis(50), stalled: Duration::from_millis(300), ..Config::default() });
    // One that stops sending.
    let stopped = Request::post("/jmap/").header(header::AUTHORIZATION, basic()).body(Body::from_stream(futures_util::stream::pending::<Result<Bytes, std::io::Error>>())).unwrap();
    assert_eq!(r.clone().oneshot(stopped).await.unwrap().status(), StatusCode::REQUEST_TIMEOUT);
    // One that doesn't read a long answer, which keeps its turn for a while.
    let echo = |n: usize| json!({ "using": USING, "methodCalls": [["Core/echo", {"x": "x".repeat(n)}, "a"]] }).to_string().into_bytes();
    let unread = r.clone().oneshot(Request::post("/jmap/").header(header::AUTHORIZATION, basic()).body(Body::from(echo(300_000))).unwrap()).await.unwrap();
    let (status, _, body) = http(&r, "POST", "/jmap/", true, echo(1)).await;
    assert_eq!((status, serde_json::from_slice::<Value>(&body).unwrap()["limit"].as_str()), (StatusCode::BAD_REQUEST, Some("maxConcurrentRequests")));
    tokio::time::sleep(Duration::from_millis(500)).await;
    let (status, headers, body) = http(&r, "POST", "/jmap/", true, echo(300_000)).await;
    assert_eq!((status, headers[header::CONTENT_LENGTH].to_str().unwrap()), (StatusCode::OK, body.len().to_string().as_str()));
    assert_eq!(serde_json::from_slice::<Value>(&body).unwrap()["methodResponses"][0][1]["x"].as_str().unwrap().len(), 300_000);
    drop(unread);
}

#[tokio::test]
async fn an_answer_is_only_so_long() {
    let mem = Mem::new();
    let r = router(&mem);
    // 500 of a tenth of a megabyte: 50 MB, if they were all sent.
    let text = "Beans, beans, beans.\n".repeat(5_000);
    let ids: Vec<String> = (0..500).map(|n| mem.deliver(&format!("From: x@y.example\nSubject: {n}\n\n{text}"))).collect();
    let get = |ids: &[String], most: u64| json!(["Email/get", {"accountId": "A1", "ids": ids, "properties": ["bodyValues"], "fetchTextBodyValues": true, "maxBodyValueBytes": most}, "g"]);
    let replies = jmap(&r, json!([["Core/echo", {"a": 1}, "e"], get(&ids, 0), get(&ids[..5], 0), get(&ids, 100)])).await;
    assert_eq!(replies[0][1], json!({"a": 1}), "calls before it are answered");
    assert_eq!((replies[1][0].as_str(), replies[1][1]["type"].as_str()), (Some("error"), Some("requestTooLarge")));
    assert_eq!((replies[2][1]["list"].as_array().unwrap().len(), replies[3][1]["list"].as_array().unwrap().len()), (5, 500), "and those after it that fit");

    // One header, asked for by many names.
    let id = mem.deliver(&format!("From: x@y.example\nX-Long: {}\n\nHi.\n", "long ".repeat(20_000)));
    let names: Vec<String> = (0..64).map(|n| format!("header:{}", "x-long".chars().enumerate().map(|(i, c)| if n >> i & 1 == 1 { c.to_ascii_uppercase() } else { c }).collect::<String>())).collect();
    let forms = ["asRaw", "asText"];
    let names: Vec<String> = names.iter().flat_map(|n| forms.map(|f| format!("{n}:{f}:all"))).collect();
    for key in ["properties", "bodyProperties"] {
        let mut args = json!({"accountId": "A1", "ids": vec![&id; 100], "properties": ["textBody"]});
        args[key] = json!(names);
        assert_eq!(jmap(&r, json!([["Email/get", args, "g"]])).await[0][1]["type"], "requestTooLarge", "{key}");
    }

    // Each answer twice the one before.
    let mut calls = vec![json!(["Core/echo", {"x": "x".repeat(100)}, "c0"])];
    for n in 1..32 {
        let of = json!({"resultOf": format!("c{}", n - 1), "name": "Core/echo", "path": ""});
        calls.push(json!(["Core/echo", {"#a": of, "#b": of}, format!("c{n}")]));
    }
    let replies = jmap(&r, json!(calls)).await;
    let first = replies.iter().position(|r| r[0] == "error").unwrap();
    assert_eq!((first > 10, replies[first][1]["type"].as_str()), (true, Some("requestTooLarge")));
    assert!(replies[first + 1..].iter().all(|r| r[1]["type"] == "invalidResultReference"), "they refer to an error");
}

#[tokio::test]
async fn mailboxes_made_moved_and_followed() {
    let mem = Mem::new();
    let r = router(&mem);
    let got = one(&r, "Mailbox/get", json!({"accountId": "A1"})).await;
    let state = got["state"].as_str().unwrap().to_string();
    let list = got["list"].as_array().unwrap();
    assert_eq!(list.len(), 6);
    assert_eq!((list[0]["name"].as_str(), list[0]["role"].as_str(), list[0]["myRights"]["mayDelete"].as_bool()), (Some("INBOX"), Some("inbox"), Some(false)));

    // A parent and its child, made in one call.
    let set = one(&r, "Mailbox/set", json!({"accountId": "A1", "create": {"g": {"name": "Garden"}, "b": {"name": "Beans", "parentId": "#g"}, "x": {"name": "Bad", "role": "inbox"}}})).await;
    let (garden, beans) = (set["created"]["g"]["id"].as_str().unwrap().to_string(), set["created"]["b"]["id"].as_str().unwrap().to_string());
    assert_eq!(set["notCreated"]["x"]["type"], "invalidProperties");
    let changes = one(&r, "Mailbox/changes", json!({"accountId": "A1", "sinceState": state})).await;
    assert_eq!(changes["created"], json!([garden, beans]));
    let tree = one(&r, "Mailbox/query", json!({"accountId": "A1", "sortAsTree": true, "filter": {"hasAnyRole": false}})).await;
    assert_eq!(tree["ids"], json!([garden, beans]));
    let children = one(&r, "Mailbox/query", json!({"accountId": "A1", "filter": {"parentId": garden}})).await;
    assert_eq!(children["ids"], json!([beans]));

    // Renamed, and moved to the top; the inbox stays.
    let set = one(&r, "Mailbox/set", json!({"accountId": "A1", "update": {beans.clone(): {"name": "Runner beans", "parentId": null}}, "destroy": ["M1"]})).await;
    assert_eq!(set["updated"], json!({beans.clone(): null}));
    assert_eq!(set["notDestroyed"]["M1"]["type"], "forbidden");
    let got = one(&r, "Mailbox/get", json!({"accountId": "A1", "ids": [beans.clone(), "M99"], "properties": ["name", "parentId"]})).await;
    assert_eq!(got["list"], json!([{"id": beans, "name": "Runner beans", "parentId": null}]));
    assert_eq!(got["notFound"], json!(["M99"]));
    let set = one(&r, "Mailbox/set", json!({"accountId": "A1", "destroy": [garden]})).await;
    assert_eq!(set["destroyed"], json!([garden]));
}

#[tokio::test]
async fn emails_found_read_filed_and_followed() {
    let mem = Mem::new();
    let r = router(&mem);
    let beans = mem.deliver(BEANS);
    mem.deliver("From: Cat <cat@sender.example>\nTo: ann@example.test\nSubject: Peas\nMessage-ID: <peas@sender.example>\n\nAnd peas?\n");
    mem.deliver("From: Bob <bob@sender.example>\nTo: ann@example.test\nSubject: Re: Beans\nIn-Reply-To: <beans@sender.example>\n\nNot yet: soon.\n");
    let state = one(&r, "Email/get", json!({"accountId": "A1", "ids": []})).await["state"].as_str().unwrap().to_string();

    // Found, then read, in one request: the query's ids, and the threads they are in.
    let replies = jmap(&r, json!([
        ["Email/query", {"accountId": "A1", "filter": {"operator": "AND", "conditions": [{"inMailbox": "M1"}, {"text": "beans"}]}, "sort": [{"property": "receivedAt", "isAscending": true}], "calculateTotal": true}, "q"],
        ["Email/get", {"accountId": "A1", "#ids": {"resultOf": "q", "name": "Email/query", "path": "/ids"}, "properties": ["threadId", "subject", "from", "preview", "hasAttachment", "keywords"]}, "g"],
        ["Thread/get", {"accountId": "A1", "#ids": {"resultOf": "g", "name": "Email/get", "path": "/list/*/threadId"}}, "t"],
        ["SearchSnippet/get", {"accountId": "A1", "filter": {"text": "beans"}, "#emailIds": {"resultOf": "q", "name": "Email/query", "path": "/ids"}}, "s"],
    ])).await;
    assert_eq!(replies[0][1]["total"], 2);
    let ids = replies[0][1]["ids"].clone();
    assert_eq!(ids[0], beans);
    let list = &replies[1][1]["list"];
    assert_eq!((list[0]["subject"].as_str(), list[0]["from"][0]["name"].as_str(), list[0]["hasAttachment"].as_bool()), (Some("Beans"), Some("Bob"), Some(true)));
    assert_eq!(list[0]["preview"], "Are the runner beans up yet?");
    assert_eq!(list[0]["threadId"], list[1]["threadId"], "a reply is in its thread");
    assert_eq!(replies[2][1]["list"][0]["emailIds"], ids);
    assert_eq!(replies[3][1]["list"][0]["subject"], "<mark>Beans</mark>");
    assert_eq!(replies[3][1]["list"][0]["preview"], "Are the runner <mark>beans</mark> up yet?");
    let collapsed = one(&r, "Email/query", json!({"accountId": "A1", "collapseThreads": true, "calculateTotal": true})).await;
    assert_eq!(collapsed["total"], 2);

    // Its body and its picture.
    let got = one(&r, "Email/get", json!({"accountId": "A1", "ids": [beans], "properties": ["blobId", "textBody", "attachments", "bodyValues"], "fetchTextBodyValues": true})).await;
    let email = &got["list"][0];
    let text_part = email["textBody"][0]["partId"].as_str().unwrap();
    assert_eq!(email["bodyValues"][text_part]["value"], "Are the runner beans up yet?");
    let picture = &email["attachments"][0];
    assert_eq!((picture["name"].as_str(), picture["type"].as_str(), picture["size"].as_u64()), (Some("beans.png"), Some("image/png"), Some(8)));
    let path = format!("/jmap/download/A1/{}/beans.png?accept=image/png", picture["blobId"].as_str().unwrap());
    let (status, headers, body) = http(&r, "GET", &path, true, vec![]).await;
    assert_eq!((status, &body[..]), (StatusCode::OK, &b"\x89PNG\r\n\x1a\n"[..]));
    assert_eq!(headers[header::CONTENT_TYPE], "image/png");
    assert_eq!(headers[header::CONTENT_DISPOSITION], "attachment; filename*=UTF-8''beans.png");
    assert!(headers[header::CONTENT_SECURITY_POLICY].to_str().unwrap().starts_with("sandbox"));
    let (status, _, whole) = http(&r, "GET", &format!("/jmap/download/A1/{}/m.eml", email["blobId"].as_str().unwrap()), true, vec![]).await;
    assert_eq!((status, whole.len()), (StatusCode::OK, BEANS.replace('\n', "\r\n").len()));
    assert_eq!(http(&r, "GET", "/jmap/download/A2/B1/m.eml", true, vec![]).await.0, StatusCode::NOT_FOUND);

    // Read, flagged and filed, by patches.
    let set = one(&r, "Email/set", json!({"accountId": "A1", "update": {
        beans.clone(): {"keywords/$seen": true, "keywords/$Flagged": true, "mailboxIds/M1": null, "mailboxIds/M4": true},
        "E99": {"keywords/$seen": true},
    }})).await;
    assert_eq!(set["updated"], json!({beans.clone(): null}));
    assert_eq!(set["notUpdated"]["E99"]["type"], "notFound");
    let bad = one(&r, "Email/set", json!({"accountId": "A1", "update": {beans.clone(): {"mailboxIds/M2": true}}})).await;
    assert_eq!(bad["notUpdated"][&beans]["type"], "tooManyMailboxes");
    let bad = one(&r, "Email/set", json!({"accountId": "A1", "update": {beans.clone(): {"subject": "x"}}})).await;
    assert_eq!(bad["notUpdated"][&beans]["type"], "invalidProperties");
    let got = one(&r, "Email/get", json!({"accountId": "A1", "ids": [beans], "properties": ["keywords", "mailboxIds"]})).await;
    assert_eq!(got["list"][0]["keywords"], json!({"$flagged": true, "$seen": true}));
    assert_eq!(got["list"][0]["mailboxIds"], json!({"M4": true}));
    let flagged = one(&r, "Email/query", json!({"accountId": "A1", "filter": {"hasKeyword": "$flagged"}})).await;
    assert_eq!(flagged["ids"], json!([beans]));

    // What changed since, for a client that was away; and one taken away.
    let changes = one(&r, "Email/changes", json!({"accountId": "A1", "sinceState": state})).await;
    assert_eq!((changes["created"].clone(), changes["updated"].clone()), (json!([]), json!([beans])));
    let mailboxes = one(&r, "Mailbox/changes", json!({"accountId": "A1", "sinceState": state})).await;
    assert_eq!(mailboxes["created"], json!([]));
    let set = one(&r, "Email/set", json!({"accountId": "A1", "destroy": [beans]})).await;
    assert_eq!(set["destroyed"], json!([beans]));
    let threads = one(&r, "Thread/changes", json!({"accountId": "A1", "sinceState": state})).await;
    assert_eq!(threads["updated"].as_array().unwrap().len(), 1, "{threads}");
    let quota = one(&r, "Quota/get", json!({"accountId": "A1"})).await;
    assert_eq!((quota["list"][0]["resourceType"].as_str(), quota["list"][0]["hardLimit"].as_u64()), (Some("octets"), Some(1 << 30)));
}

#[tokio::test]
async fn the_vacation_response_is_one_thing_to_update() {
    let mem = Mem::new();
    let router = router(&mem);
    let got = one(&router, "VacationResponse/get", json!({ "accountId": "A1", "ids": null })).await;
    assert_eq!(got["list"], json!([{ "id": "singleton", "isEnabled": false, "fromDate": null, "toDate": null, "subject": null, "textBody": null, "htmlBody": null }]), "{got}");
    let set = one(&router, "VacationResponse/set", json!({ "accountId": "A1", "update": { "singleton": { "isEnabled": true, "textBody": "Away.", "toDate": "2026-12-28T00:00:00Z" } }, "create": { "x": {} }, "destroy": ["singleton"] })).await;
    assert!(set["updated"].as_object().unwrap().contains_key("singleton"), "{set}");
    assert_eq!((set["notCreated"]["x"]["type"].as_str(), set["notDestroyed"]["singleton"]["type"].as_str()), (Some("singleton"), Some("singleton")));
    assert_ne!(set["oldState"], set["newState"]);
    let v = mem.data.lock().unwrap().vacation.clone();
    assert_eq!((v.is_enabled, v.text_body.as_deref(), v.to_date), (true, Some("Away."), Some(1_798_416_000)));
    let bad = one(&router, "VacationResponse/set", json!({ "accountId": "A1", "update": { "singleton": { "fromDate": "soon" }, "other": { "isEnabled": false } } })).await;
    assert_eq!((bad["notUpdated"]["singleton"]["type"].as_str(), bad["notUpdated"]["other"]["type"].as_str()), (Some("invalidProperties"), Some("notFound")), "{bad}");
    let picked = one(&router, "VacationResponse/get", json!({ "accountId": "A1", "ids": ["singleton", "nope"], "properties": ["textBody"] })).await;
    assert_eq!((picked["list"][0].clone(), picked["notFound"].clone()), (json!({ "id": "singleton", "textBody": "Away." }), json!(["nope"])));
}

#[tokio::test]
async fn uploaded_messages_are_imported() {
    let mem = Mem::new();
    let r = router(&mem);
    let (status, _, body) = http(&r, "POST", "/jmap/upload/A1/", true, BEANS.replace('\n', "\r\n").into_bytes()).await;
    assert_eq!(status, StatusCode::CREATED);
    let blob = serde_json::from_slice::<Value>(&body).unwrap()["blobId"].as_str().unwrap().to_string();
    let imported = one(&r, "Email/import", json!({"accountId": "A1", "emails": {
        "i": {"blobId": blob, "mailboxIds": {"M4": true}, "keywords": {"$seen": true}},
        "j": {"blobId": "U999", "mailboxIds": {"M4": true}},
    }})).await;
    assert_eq!(imported["notCreated"]["j"]["type"], "blobNotFound");
    let id = imported["created"]["i"]["id"].as_str().unwrap();
    let got = one(&r, "Email/get", json!({"accountId": "A1", "ids": [id], "properties": ["subject", "mailboxIds", "keywords"]})).await;
    assert_eq!(got["list"][0], json!({"id": id, "subject": "Beans", "mailboxIds": {"M4": true}, "keywords": {"$seen": true}}));
    assert_eq!(http(&r, "POST", "/jmap/upload/A2/", true, b"x".to_vec()).await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_draft_written_then_sent() {
    let mem = Mem::new();
    let r = router(&mem);
    let (_, _, body) = http(&r, "POST", "/jmap/upload/A1/", true, b"%PDF-1.4\n".to_vec()).await;
    let pdf = serde_json::from_slice::<Value>(&body).unwrap()["blobId"].as_str().unwrap().to_string();
    let replies = jmap(&r, json!([
        ["Identity/get", {"accountId": "A1"}, "i"],
        ["Email/set", {"accountId": "A1", "create": {"d": {
            "mailboxIds": {"M2": true},
            "keywords": {"$draft": true, "$seen": true},
            "from": [{"name": "Ann", "email": USER}],
            "to": [{"name": "Bob", "email": "bob@sender.example"}],
            "bcc": [{"email": "cat@sender.example"}],
            "subject": "Plans for the allotment",
            "textBody": [{"partId": "t", "type": "text/plain"}],
            "bodyValues": {"t": {"value": "Beans first, then peas.\n"}},
            "attachments": [{"blobId": pdf, "type": "application/pdf", "name": "plan.pdf"}],
        }}}, "e"],
        ["EmailSubmission/set", {"accountId": "A1", "create": {"s": {"identityId": "I1", "emailId": "#d"}},
            "onSuccessUpdateEmail": {"#s": {"mailboxIds/M2": null, "mailboxIds/M3": true, "keywords/$draft": null}}}, "s"],
    ])).await;
    assert_eq!(replies[0][1]["list"][0]["email"], USER);
    let draft = replies[1][1]["created"]["d"]["id"].as_str().unwrap().to_string();
    assert_eq!(replies[2][0], "EmailSubmission/set");
    assert_eq!(replies[2][1]["created"]["s"]["undoStatus"], "final");
    // The implicit Email/set, which filed it in Sent.
    assert_eq!((replies[3][0].as_str(), replies[3][2].as_str()), (Some("Email/set"), Some("s")));
    assert_eq!(replies[3][1]["updated"], json!({draft.clone(): null}));
    let got = one(&r, "Email/get", json!({"accountId": "A1", "ids": [draft], "properties": ["mailboxIds", "keywords", "bcc", "attachments", "messageId"]})).await;
    let email = &got["list"][0];
    assert_eq!((email["mailboxIds"].clone(), email["keywords"].clone()), (json!({"M3": true}), json!({"$seen": true})));
    assert_eq!(email["bcc"], json!([{"name": null, "email": "cat@sender.example"}]), "her own copy says who had a secret copy");
    assert_eq!(email["attachments"][0]["name"], "plan.pdf");
    assert_eq!(email["messageId"], json!(["u1234@example.test"]));

    // What was sent: to all three, but not saying so of Cat.
    let (from, to, raw) = mem.data.lock().unwrap().sent[0].clone();
    assert_eq!((from.as_str(), to), (USER, vec!["bob@sender.example".to_string(), "cat@sender.example".to_string()]));
    let raw = String::from_utf8(raw).unwrap();
    assert!(!raw.contains("cat@") && raw.contains("Subject: Plans for the allotment"), "{raw}");

    let refused = one(&r, "EmailSubmission/set", json!({"accountId": "A1", "create": {"x": {"identityId": "I9", "emailId": draft}, "y": {"identityId": "I1", "emailId": "E99"}}})).await;
    assert_eq!((refused["notCreated"]["x"]["properties"].clone(), refused["notCreated"]["y"]["properties"].clone()), (json!(["identityId"]), json!(["emailId"])));
    let identity = one(&r, "Identity/set", json!({"accountId": "A1", "create": {"n": {"email": "x@example.test"}}})).await;
    assert_eq!(identity["notCreated"]["n"]["type"], "forbidden");
}

/// A server on a port of its own, for push and for jmap-client.
async fn serve(mem: &Mem) -> std::net::SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let r = router(mem);
    tokio::spawn(async move { axum::serve(listener, r).await });
    addr
}

#[tokio::test(flavor = "multi_thread")]
async fn changes_are_pushed_by_event_source() {
    let mem = Mem::new();
    let addr = serve(&mem).await;
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    let ask = format!("GET /jmap/eventsource/?types=Email,Mailbox&closeafter=no&ping=1 HTTP/1.1\r\nHost: {addr}\r\nAuthorization: {}\r\nAccept: text/event-stream\r\n\r\n", basic());
    stream.write_all(ask.as_bytes()).await.unwrap();
    let mut lines = BufReader::new(stream);
    let mut line = String::new();
    lines.read_line(&mut line).await.unwrap();
    assert!(line.starts_with("HTTP/1.1 200"), "{line}");
    let mut events = Vec::new();
    let pushed = tokio::time::timeout(Duration::from_secs(10), async {
        let mut delivered = false;
        loop {
            line.clear();
            if lines.read_line(&mut line).await.unwrap() == 0 {
                return None;
            }
            if line.starts_with("event: ") {
                events.push(line.trim().to_string());
                // Pings come first; then a change.
                if !delivered {
                    mem.deliver("From: x@y.example\nSubject: Hi\n\nHi.\n");
                    delivered = true;
                }
            }
            if let Some(data) = line.strip_prefix("data: ")
                && data.contains("StateChange")
            {
                return Some(serde_json::from_str::<Value>(data.trim()).unwrap());
            }
        }
    })
    .await
    .unwrap()
    .unwrap();
    assert_eq!(events[0], "event: ping");
    let changed = &pushed["changed"]["A1"];
    assert_eq!((changed["Email"].as_str(), changed["Mailbox"].as_str(), changed.get("Thread")), (Some("1"), Some("1"), None));
}

#[tokio::test(flavor = "multi_thread")]
async fn requests_and_pushes_over_a_websocket() {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::{Message, client::IntoClientRequest};
    let mem = Mem::new();
    let addr = serve(&mem).await;
    let mut ask = format!("ws://{addr}/jmap/ws").into_client_request().unwrap();
    ask.headers_mut().insert("Sec-WebSocket-Protocol", "jmap".parse().unwrap());
    ask.headers_mut().insert("Authorization", basic().parse().unwrap());
    let (mut ws, response) = tokio_tungstenite::connect_async(ask).await.unwrap();
    assert_eq!(response.headers()["sec-websocket-protocol"], "jmap");

    let request = json!({"@type": "Request", "id": "r1", "using": USING, "methodCalls": [["Mailbox/get", {"accountId": "A1", "ids": ["M1"]}, "c"]]});
    ws.send(Message::Text(request.to_string().into())).await.unwrap();
    let reply: Value = serde_json::from_str(ws.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
    assert_eq!((reply["@type"].as_str(), reply["requestId"].as_str()), (Some("Response"), Some("r1")));
    assert_eq!(reply["methodResponses"][0][1]["list"][0]["name"], "INBOX");
    ws.send(Message::Text("{\"@type\": \"Nothing\", \"id\": \"r2\"}".into())).await.unwrap();
    let reply: Value = serde_json::from_str(ws.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
    assert_eq!((reply["@type"].as_str(), reply["requestId"].as_str()), (Some("RequestError"), Some("r2")));

    ws.send(Message::Text(json!({"@type": "WebSocketPushEnable", "dataTypes": ["Email"]}).to_string().into())).await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    mem.deliver("From: x@y.example\nSubject: Hi\n\nHi.\n");
    let pushed: Value = serde_json::from_str(tokio::time::timeout(Duration::from_secs(10), ws.next()).await.unwrap().unwrap().unwrap().to_text().unwrap()).unwrap();
    assert_eq!((pushed["@type"].as_str(), pushed["pushState"].as_str()), (Some("StateChange"), Some("1")));
    assert_eq!(pushed["changed"]["A1"], json!({"Email": "1"}));

    // A client back from elsewhere, having missed a change, is told at once.
    mem.deliver("From: x@y.example\nSubject: Again\n\nHi.\n");
    let _ = tokio::time::timeout(Duration::from_secs(10), ws.next()).await.unwrap();
    ws.send(Message::Text(json!({"@type": "WebSocketPushEnable", "dataTypes": null, "pushState": "1"}).to_string().into())).await.unwrap();
    let pushed: Value = serde_json::from_str(tokio::time::timeout(Duration::from_secs(10), ws.next()).await.unwrap().unwrap().unwrap().to_text().unwrap()).unwrap();
    assert_eq!(pushed["pushState"], "2");

    // A password taken back ends it.
    mem.data.lock().unwrap().revoked = true;
    let ended = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match ws.next().await {
                None | Some(Err(_)) | Some(Ok(Message::Close(_))) => return,
                Some(Ok(_)) => {}
            }
        }
    })
    .await;
    assert!(ended.is_ok(), "the connection went on");
}

#[tokio::test(flavor = "multi_thread")]
async fn jmap_client_reads_files_and_writes() {
    use jmap_client::client::Client;
    use jmap_client::mailbox::Role;
    let mem = Mem::new();
    let beans = mem.deliver(BEANS);
    let addr = serve(&mem).await;
    let client = Client::new().credentials((USER, PASSWORD)).follow_redirects(["127.0.0.1"]).connect(&format!("http://{addr}")).await.unwrap();

    let inbox = client.mailbox_query(Some(jmap_client::mailbox::query::Filter::role(Role::Inbox)), None::<Vec<_>>).await.unwrap().take_ids().pop().unwrap();
    assert_eq!(inbox, "M1");
    let garden = client.mailbox_create("Garden", None::<String>, Role::None).await.unwrap().take_id();
    let found = client.email_query(Some(jmap_client::email::query::Filter::in_mailbox(&inbox)), None::<Vec<_>>).await.unwrap().take_ids();
    assert_eq!(found, std::slice::from_ref(&beans));
    let email = client.email_get(&beans, None::<Vec<_>>).await.unwrap().unwrap();
    assert_eq!(email.subject(), Some("Beans"));
    assert_eq!(email.from().unwrap()[0].email(), "bob@sender.example");
    assert_eq!(email.attachments().unwrap()[0].name(), Some("beans.png"));
    client.email_set_keyword(&beans, "$seen", true).await.unwrap();
    // Adding a second mailbox is refused, as an email is in one here; moving it is not.
    assert!(client.email_set_mailbox(&beans, &garden, true).await.is_err());
    client.email_set_mailboxes(&beans, [&garden]).await.unwrap();
    let email = client.email_get(&beans, None::<Vec<_>>).await.unwrap().unwrap();
    assert_eq!(email.mailbox_ids(), [garden.as_str()]);
    assert_eq!(email.keywords(), ["$seen"]);
    let changes = client.email_changes("0", None).await.unwrap();
    assert_eq!(changes.created(), std::slice::from_ref(&beans));

    // Imported from bytes it uploads.
    let imported = client.email_import(b"From: a@b.example\r\nSubject: Imported\r\n\r\nHello.\r\n".to_vec(), [&inbox], None::<Vec<&str>>, None).await.unwrap();
    let got = client.email_get(imported.id().unwrap(), None::<Vec<_>>).await.unwrap().unwrap();
    assert_eq!(got.subject(), Some("Imported"));
    client.email_destroy(imported.id().unwrap()).await.unwrap();
    assert!(client.email_get(imported.id().unwrap(), None::<Vec<_>>).await.unwrap().is_none());
    client.mailbox_destroy(&garden, true).await.unwrap();
}
