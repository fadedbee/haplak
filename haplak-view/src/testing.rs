//! A client that speaks LiveView's protocol over real sockets, as the
//! JavaScript client does, for tests: it loads a page over HTTP, joins its
//! view over the WebSocket, sends events, and merges diffs exactly as the
//! browser merges them ([`ClientTree`]), so [`LiveClient::html`] is what a
//! browser would show.  It follows live navigation; a full redirect is
//! reported, not followed.

use crate::pure::leave::Leave;
use crate::pure::client::ClientTree;
use crate::pure::html::escape;
use base64::Engine;
use crate::pure::params::encode;
use crate::pure::protocol::{ChanMsg, SERIALIZER_VSN};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::net::SocketAddr;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

/// The browser that [`http`] and [`LiveClient`] say they are.
pub const USER_AGENT: &str = "haplak-view LiveClient";

/// How long to wait for any one reply.
pub const TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Debug, Clone)]
pub struct HttpReply {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl HttpReply {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }

    pub fn location(&self) -> Option<&str> {
        self.header("location")
    }

    /// The value cookie `name` is set to (`Set-Cookie: name=value; ...`).
    pub fn cookie(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case("set-cookie"))
            .filter_map(|(_, v)| v.split(';').next()?.split_once('='))
            .find(|(k, _)| *k == name)
            .map(|(_, v)| v)
    }
}

/// One HTTP/1.1 request (`Connection: close`).  A form body is sent as
/// `application/x-www-form-urlencoded`.
pub async fn http(addr: SocketAddr, method: &str, path: &str, cookie: Option<&str>, form: &[(&str, &str)]) -> Result<HttpReply, String> {
    let body = urlencode(form);
    let mut head = format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nUser-Agent: {USER_AGENT}\r\n");
    if let Some(c) = cookie {
        head += &format!("Cookie: {c}\r\n");
    }
    if method != "GET" {
        head += &format!("Content-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\n", body.len());
    }
    let mut tcp = TcpStream::connect(addr).await.map_err(|e| format!("connecting to {addr}: {e}"))?;
    tcp.write_all(format!("{head}\r\n{body}").as_bytes()).await.map_err(|e| e.to_string())?;
    let mut raw = Vec::new();
    tokio::time::timeout(TIMEOUT, tcp.read_to_end(&mut raw)).await.map_err(|_| format!("{method} {path}: timed out"))?.map_err(|e| e.to_string())?;
    let raw = String::from_utf8_lossy(&raw).into_owned();
    let (head, body) = raw.split_once("\r\n\r\n").ok_or_else(|| format!("{method} {path}: no headers in {raw:?}"))?;
    let mut lines = head.lines();
    let status = lines.next().and_then(|l| l.split(' ').nth(1)).and_then(|s| s.parse().ok()).ok_or("no status")?;
    let headers = lines.filter_map(|l| l.split_once(':')).map(|(k, v)| (k.trim().to_string(), v.trim().to_string())).collect();
    Ok(HttpReply { status, headers, body: body.to_string() })
}

pub fn urlencode(form: &[(&str, &str)]) -> String {
    form.iter().map(|(k, v)| format!("{}={}", encode(k), encode(v))).collect::<Vec<_>>().join("&")
}

/// `name="value"` in `html`, after `after` (the first match).
fn attr_after<'a>(html: &'a str, after: &str, name: &str) -> Option<&'a str> {
    let start = html.find(after)?;
    let rest = &html[start..];
    let key = format!("{name}=\"");
    let i = rest.find(&key)? + key.len();
    let end = rest[i..].find('"')?;
    Some(&rest[i..i + end])
}

/// The ticket in a page drawn where pages may move (its `haplak-rehome` meta), which carries
/// its session to sockets at other names.
pub fn page_ticket(html: &str) -> Option<String> {
    let content = attr_after(html, "name=\"haplak-rehome\"", "content")?;
    let json = content.replace("&quot;", "\"").replace("&#39;", "'").replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&");
    serde_json::from_str::<Value>(&json).ok()?["ticket"].as_str().map(String::from)
}

/// The page's scripts and stylesheets, as the browser resolves them (`http://addr/...`): what
/// `app.js` marks `phx-track-static`, so each join names them.
fn tracked_files(html: &str, addr: SocketAddr) -> Vec<String> {
    let mut found = Vec::new();
    for (tag, attr) in [("<script", "src"), ("<link", "href")] {
        for (i, _) in html.match_indices(tag) {
            let el = &html[i..i + html[i..].find('>').unwrap_or(html.len() - i)];
            if tag == "<link" && !el.contains("stylesheet") {
                continue;
            }
            if let Some(url) = attr_after(el, tag, attr) {
                found.push(if url.starts_with('/') && !url.starts_with("//") { format!("http://{addr}{url}") } else { url.to_string() });
            }
        }
    }
    found
}

/// A file for [`LiveClient::upload`].
#[derive(Clone, Copy, Debug)]
pub struct TestFile<'a> {
    pub name: &'a str,
    pub media_type: &'a str,
    pub content: &'a [u8],
}

/// What a call fails with when its view panicked (the server sent
/// `phx_error`).
pub const CRASHED: &str = "the view crashed";

/// What an event (or a push) led to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Stayed,
    /// Patched to this URL (same view).
    Patched(String),
    /// Navigated to this path, and joined its view.
    Navigated(String),
    /// A full page load of this path was asked for (not followed).
    Redirected(String),
}

pub struct LiveClient {
    addr: SocketAddr,
    ws: WebSocketStream<MaybeTlsStream<TcpStream>>,
    topic: String,
    join_ref: String,
    /// How many times this view has joined, as the client says when it joins again.
    mounts: u64,
    next_ref: u64,
    session: String,
    tree: ClientTree,
    title: Option<String>,
    url: String,
    /// The URLs before it, as the browser's "back" would visit them.
    history: Vec<String>,
    /// What pushes asked for, since the last call.
    pushed: Option<Outcome>,
    /// A pushed `live_redirect` not yet followed.
    to_follow: Option<Value>,
    /// The next file's ref (counted for the whole page, as the client does).
    next_file: u64,
    /// Events pushed for the page's hooks, not yet taken.
    events: Vec<(String, Value)>,
    /// The last answer to a hook's event, not yet taken.
    reply: Option<Value>,
    /// What the app's JavaScript gives on each join.
    params: Value,
    /// The page's scripts and stylesheets, named on each join.
    tracked: Vec<String>,
    /// The protocol the node chose for the socket, if it chose one.
    protocol: Option<String>,
    /// Told that the node can't serve, while this waited for something else.
    limited: bool,
}

/// Where [`LiveClient::connect_moved`] sends its socket.
struct Moved<'a> {
    page: &'a str,
    here: &'a str,
    ticket: Option<&'a str>,
}

impl LiveClient {
    /// Loads `path` over HTTP (it must be a live view, served 200), then
    /// connects and joins it, as a browser would.
    pub async fn connect(addr: SocketAddr, path: &str, cookie: Option<&str>) -> Result<LiveClient, String> {
        Self::open(addr, path, cookie, None, "").await
    }

    /// As [`connect`](Self::connect), with what the app's JavaScript would give in
    /// `window.HaplakParams` ([`LiveContext::connect_params`](crate::LiveContext::connect_params)).
    pub async fn connect_with(addr: SocketAddr, path: &str, cookie: Option<&str>, params: &[(&str, &str)]) -> Result<LiveClient, String> {
        let mut given = serde_json::Map::new();
        given.extend(params.iter().map(|(k, v)| (k.to_string(), json!(v))));
        Self::open_with(addr, path, cookie, None, "", Value::Object(given)).await
    }

    /// As [`connect`](Self::connect), for a page at the name `page` (its socket's `Origin`)
    /// whose socket goes to the name `here` (its `Host`), as a page moving to another node does:
    /// the cookie loads the page but isn't sent with the socket (a browser sends it only to the
    /// page's name); `ticket` is, in `Sec-WebSocket-Protocol` (the page's own is
    /// [`page_ticket`]).
    pub async fn connect_moved(addr: SocketAddr, path: &str, cookie: Option<&str>, page: &str, here: &str, ticket: Option<&str>) -> Result<LiveClient, String> {
        Self::open(addr, path, cookie, Some(Moved { page, here, ticket }), "").await
    }

    /// As [`connect`](Self::connect) or, given `moved` (`page`, `here` and `ticket`, as
    /// [`connect_moved`](Self::connect_moved) takes them), as that, for a page coming back
    /// after it lost a socket: `why` (`lost`, `stopping` or `cannot-serve`) and `tries` go in the
    /// socket's address, as the page's script sends them, for the node's figures
    /// ([`OpenPages::figures`](crate::OpenPages::figures)).
    pub async fn connect_back(addr: SocketAddr, path: &str, cookie: Option<&str>, moved: Option<(&str, &str, Option<&str>)>, why: &str, tries: u64) -> Result<LiveClient, String> {
        let query = format!("&{}={}&{}={tries}", crate::pure::figures::MOVED_PARAM, encode(why), crate::pure::figures::TRIES_PARAM);
        Self::open(addr, path, cookie, moved.map(|(page, here, ticket)| Moved { page, here, ticket }), &query).await
    }

    /// The protocol the node chose for the socket (`phoenix`, when offered a ticket).
    pub fn protocol(&self) -> Option<&str> {
        self.protocol.as_deref()
    }

    async fn open(addr: SocketAddr, path: &str, cookie: Option<&str>, moved: Option<Moved<'_>>, query: &str) -> Result<LiveClient, String> {
        Self::open_with(addr, path, cookie, moved, query, json!({})).await
    }

    async fn open_with(addr: SocketAddr, path: &str, cookie: Option<&str>, moved: Option<Moved<'_>>, query: &str, params: Value) -> Result<LiveClient, String> {
        let page = http(addr, "GET", path, cookie, &[]).await?;
        if page.status != 200 {
            return Err(format!("GET {path}: {} {}", page.status, page.location().unwrap_or("")));
        }
        let csrf = attr_after(&page.body, "name=\"csrf-token\"", "content").ok_or("no CSRF token in the page")?.to_string();
        let id = attr_after(&page.body, "data-phx-main", "id").or_else(|| {
            let i = page.body.find("data-phx-main")?;
            let before = &page.body[..i];
            let j = before.rfind("id=\"")? + 4;
            before[j..].split('"').next()
        });
        let id = id.ok_or("no live view container in the page")?.to_string();
        let session = attr_after(&page.body, "data-phx-main", "data-phx-session").ok_or("no data-phx-session")?.to_string();
        let mut req = format!("ws://{addr}/live/websocket?_csrf_token={}&vsn={SERIALIZER_VSN}{query}", encode(&csrf)).into_client_request().map_err(|e| e.to_string())?;
        let h = req.headers_mut();
        h.insert("User-Agent", tokio_tungstenite::tungstenite::http::HeaderValue::from_static(USER_AGENT));
        let parse = |v: String| v.parse().map_err(|_| format!("bad header value {v:?}"));
        match &moved {
            None => {
                h.insert("Origin", parse(format!("http://{addr}"))?);
                if let Some(c) = cookie {
                    h.insert("Cookie", parse(c.to_string())?);
                }
            }
            Some(m) => {
                h.insert("Origin", parse(format!("http://{}", m.page))?);
                h.insert("Host", parse(m.here.to_string())?);
                if let Some(ticket) = m.ticket {
                    let bearer = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(ticket);
                    h.insert("Sec-WebSocket-Protocol", parse(format!("{}, {}{bearer}", crate::pure::rehome::PROTOCOL, crate::pure::rehome::BEARER_PREFIX))?);
                }
            }
        }
        let (ws, resp) = tokio_tungstenite::connect_async(req).await.map_err(|e| format!("WebSocket: {e}"))?;
        let protocol = resp.headers().get("Sec-WebSocket-Protocol").and_then(|v| v.to_str().ok()).map(String::from);
        let mut c = LiveClient {
            addr,
            ws,
            topic: format!("lv:{id}"),
            join_ref: String::new(),
            mounts: 0,
            next_ref: 0,
            session,
            tree: ClientTree::new(json!({"s": [""]})),
            title: None,
            url: path.to_string(),
            history: Vec::new(),
            pushed: None,
            to_follow: None,
            next_file: 0,
            events: Vec::new(),
            reply: None,
            params,
            tracked: tracked_files(&page.body, addr),
            protocol,
            limited: false,
        };
        match c.join(json!({"url": format!("http://{addr}{path}")}), None).await? {
            Outcome::Stayed => Ok(c),
            other => Err(format!("joining {path}: {other:?}")),
        }
    }

    /// Joins the view again on the same socket, as the browser does after
    /// a `phx_error` (a call whose view panicked fails with [`CRASHED`]).
    pub async fn rejoin(&mut self) -> Result<Outcome, String> {
        self.tree = ClientTree::new(json!({"s": [""]}));
        let url = format!("http://{}{}", self.addr, self.url);
        self.join(json!({"url": url}), None).await
    }

    /// Replaces the scripts and stylesheets named on later joins, as if the page had been drawn
    /// by another build (the node then pushes `haplak:stale`, which [`Self::take_events`] gives).
    pub fn track_static(&mut self, urls: Vec<String>) {
        self.tracked = urls;
    }

    /// The scripts and stylesheets named on each join: those of the page, until
    /// [`Self::track_static`].
    pub fn tracked(&self) -> &[String] {
        &self.tracked
    }

    /// The view's HTML, as the browser has it. Panics if two elements with `:animate` or
    /// `:highlight` have the same id, as the browser couldn't tell them apart (a component drawn twice in the page, say).
    pub fn html(&self) -> String {
        let html = self.tree.to_html();
        if let Some(id) = crate::pure::animate::repeated_id(&html) {
            panic!("two elements have the id {id:?}, so :animate and :highlight can't tell them apart: give each an id of its own");
        }
        html
    }

    pub fn title(&self) -> Option<&str> {
        self.title.as_deref()
    }

    /// The path (and query) of the view now joined.
    pub fn url(&self) -> &str {
        &self.url
    }

    /// The URLs that "back" would visit, the last one first.
    pub fn history(&self) -> impl Iterator<Item = &str> {
        self.history.iter().rev().map(String::as_str)
    }

    /// Goes to another URL, which is added to the history unless `kind` is "replace".
    fn went(&mut self, to: &str, kind: Option<&str>) {
        let old = std::mem::replace(&mut self.url, to.to_string());
        if kind != Some("replace") {
            self.history.push(old);
        }
    }

    fn take_ref(&mut self) -> String {
        self.next_ref += 1;
        self.next_ref.to_string()
    }

    async fn send(&mut self, join_ref: Option<String>, topic: &str, event: &str, payload: Value) -> Result<String, String> {
        let r = self.take_ref();
        let m = ChanMsg { join_ref, msg_ref: Some(r.clone()), topic: topic.into(), event: event.into(), payload };
        self.ws.send(Message::Text(m.encode().into())).await.map_err(|e| e.to_string())?;
        Ok(r)
    }

    async fn recv(&mut self, timeout: Duration) -> Result<ChanMsg, String> {
        loop {
            let m = tokio::time::timeout(timeout, self.ws.next()).await.map_err(|_| "timed out waiting for the server".to_string())?;
            match m {
                Some(Ok(Message::Text(t))) => return ChanMsg::parse(t.as_str()).ok_or_else(|| format!("not a channel message: {t}")),
                Some(Ok(Message::Close(_))) | None => return Err("the server closed the socket".into()),
                Some(Ok(_)) => continue,
                Some(Err(e)) => return Err(e.to_string()),
            }
        }
    }

    /// Notes whether the node says that it can't serve, or that it can again, for
    /// [`told_to_leave`](Self::told_to_leave). It may say so before the view has joined.
    fn note_limited(&mut self, m: &ChanMsg) {
        if m.topic == crate::pure::leave::TOPIC {
            self.limited = m.event == crate::pure::leave::EVENT && m.payload["reason"] == Leave::CannotServe.as_str();
        }
    }

    /// Takes a pushed message for this view.
    fn on_push(&mut self, m: ChanMsg) {
        self.note_limited(&m);
        if m.topic != self.topic {
            return;
        }
        match m.event.as_str() {
            "diff" => self.merge(m.payload),
            "live_redirect" => self.to_follow = Some(m.payload),
            "live_patch" => {
                let to = m.payload["to"].as_str().unwrap_or("").to_string();
                self.went(&to, m.payload["kind"].as_str());
                self.pushed = Some(Outcome::Patched(to));
            }
            "redirect" => self.pushed = Some(Outcome::Redirected(m.payload["to"].as_str().unwrap_or("").into())),
            _ => {}
        }
    }

    fn merge(&mut self, mut diff: Value) {
        if let Some(t) = diff.get("t").and_then(Value::as_str) {
            self.title = Some(t.to_string());
        }
        self.keep_events(&mut diff);
        self.tree.merge(diff);
    }

    /// Takes the hooks' events (`e`) out of a render or diff.
    fn keep_events(&mut self, diff: &mut Value) {
        if let Some(reply) = diff.as_object_mut().and_then(|d| d.remove("r")) {
            self.reply = Some(reply);
        }
        let Some(Value::Array(events)) = diff.as_object_mut().and_then(|d| d.remove("e")) else { return };
        for e in events {
            if let Some(name) = e[0].as_str() {
                self.events.push((name.to_string(), e[1].clone()));
            }
        }
    }

    /// The events pushed for the page's hooks since this was last asked.
    pub fn take_events(&mut self) -> Vec<(String, Value)> {
        std::mem::take(&mut self.events)
    }

    /// What a hook's `pushEvent(event, payload)` sends, from an element of the page's own.
    pub async fn hook(&mut self, event: &str, payload: Value) -> Result<Outcome, String> {
        let resp = self.call("event", json!({"type": "hook", "event": event, "value": payload})).await?;
        self.settle(resp).await
    }

    /// As [`hook`](Self::hook), from the element with this id, whose stateful component hears it
    /// (or the page, if it's in none).
    pub async fn hook_in(&mut self, id: &str, event: &str, payload: Value) -> Result<Outcome, String> {
        let cid = self.tree.component_with(&format!("id=\"{id}\""));
        let resp = self.call("event", json!({"type": "hook", "event": event, "value": payload, "cid": cid})).await?;
        self.settle(resp).await
    }

    /// The last answer to a hook's event ([`LiveContext::reply`](crate::LiveContext::reply)), if
    /// not yet taken.
    pub fn take_reply(&mut self) -> Option<Value> {
        self.reply.take()
    }

    /// The component that an event of this kind (`phx-click`) goes to: that of the `phx-target`
    /// of the first element with it, after the element with the id `within` if that's given.
    fn target(&self, kind: &str, event: &str, within: Option<&str>) -> Option<u64> {
        let html = self.html();
        let from = within.map_or(Some(0), |id| html.find(&format!("id=\"{id}\"")))?;
        let html = &html[from..];
        let tag = |i: usize| {
            let start = html[..i].rfind('<').unwrap_or(0);
            &html[start..i + html[i..].find('>').unwrap_or(html.len() - i)]
        };
        let number = |tag: &str, after: &str| {
            let rest = &tag[tag.find(after)? + after.len()..];
            rest[..rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len())].parse().ok()
        };
        match html.find(&format!("{kind}=\"{}\"", escape(event))) {
            Some(i) => number(tag(i), "phx-target=\""),
            // In a `Js` command.
            None => number(tag(html.find(&format!("&quot;event&quot;:&quot;{}&quot;", escape(event)))?), "&quot;target&quot;:"),
        }
    }

    /// Tells the server which components have gone from the page, as the client does: it asks
    /// first, as they may be about to come back.
    async fn components_gone(&mut self) -> Result<(), String> {
        let unseen = self.tree.unseen();
        if unseen.is_empty() {
            return Ok(());
        }
        self.call("cids_will_destroy", json!({"cids": unseen})).await?;
        let gone: Vec<u64> = self.tree.unseen().into_iter().filter(|n| unseen.contains(n)).collect();
        if !gone.is_empty() {
            let resp = self.call("cids_destroyed", json!({"cids": gone})).await?;
            let forgotten: Vec<u64> = resp["cids"].as_array().into_iter().flatten().filter_map(Value::as_u64).collect();
            self.tree.forget(&forgotten);
        }
        Ok(())
    }

    /// Sends `event` and waits for its reply, merging pushes meanwhile.
    async fn call(&mut self, event: &str, payload: Value) -> Result<Value, String> {
        let topic = self.topic.clone();
        let r = self.send(Some(self.join_ref.clone()), &topic, event, payload).await?;
        loop {
            let m = self.recv(TIMEOUT).await?;
            if m.event == "phx_reply" && m.msg_ref.as_deref() == Some(r.as_str()) {
                return match m.payload["status"].as_str() {
                    Some("ok") => Ok(m.payload["response"].clone()),
                    _ => Err(format!("{event} refused: {}", m.payload["response"])),
                };
            }
            if m.event == "phx_error" && m.topic == topic {
                return Err(format!("{event}: {CRASHED}"));
            }
            self.on_push(m);
        }
    }

    async fn join(&mut self, how: Value, flash: Option<&str>) -> Result<Outcome, String> {
        // Where live navigation was going, if it was.
        let prefix = format!("http://{}", self.addr);
        let going = how["redirect"].as_str().map(|u| u.strip_prefix(&prefix).unwrap_or(u).to_string());
        let mut payload = how;
        payload["session"] = json!(self.session);
        payload["static"] = Value::Null;
        payload["params"] = self.params.clone();
        payload["params"]["_mounts"] = json!(self.mounts);
        payload["params"]["_track_static"] = json!(self.tracked);
        payload["flash"] = flash.map_or(Value::Null, |f| json!(f));
        let jr = self.take_ref();
        self.join_ref = jr.clone();
        let topic = self.topic.clone();
        let r = {
            let m = ChanMsg { join_ref: Some(jr.clone()), msg_ref: Some(jr.clone()), topic: topic.clone(), event: "phx_join".into(), payload };
            self.ws.send(Message::Text(m.encode().into())).await.map_err(|e| e.to_string())?;
            jr
        };
        loop {
            let m = self.recv(TIMEOUT).await?;
            if !(m.event == "phx_reply" && m.msg_ref.as_deref() == Some(r.as_str())) {
                self.note_limited(&m);
                continue;
            }
            let resp = &m.payload["response"];
            if m.payload["status"] == "ok" {
                let mut rendered = resp["rendered"].clone();
                self.keep_events(&mut rendered);
                self.title = rendered.get("t").and_then(Value::as_str).map(String::from);
                self.tree = ClientTree::new(rendered);
                self.mounts += 1;
                return Ok(Outcome::Stayed);
            }
            if resp["live_redirect"].is_object() {
                return Box::pin(self.follow(&resp["live_redirect"])).await;
            }
            if let Some(to) = resp["redirect"]["to"].as_str() {
                return Ok(Outcome::Redirected(to.into()));
            }
            // A page of another live session (or of a newer build): LiveView's client loads
            // it in full instead, which is what this reports.
            if let (Some("unauthorized" | "stale"), Some(to)) = (resp["reason"].as_str(), &going) {
                return Ok(Outcome::Redirected(to.clone()));
            }
            return Err(format!("join refused: {resp}"));
        }
    }

    /// Leaves this view and joins the one a `live_redirect` (`to`, `kind` and
    /// `flash`) names, as the client does (the page's session token goes with it).
    async fn follow(&mut self, redirect: &Value) -> Result<Outcome, String> {
        let to = redirect["to"].as_str().unwrap_or("");
        let topic = self.topic.clone();
        let jr = self.join_ref.clone();
        self.send(Some(jr), &topic, "phx_leave", json!({})).await?;
        self.mounts = 0;
        let full = format!("http://{}{to}", self.addr);
        match self.join(json!({"redirect": full}), redirect["flash"].as_str()).await? {
            Outcome::Stayed => {
                self.went(to, redirect["kind"].as_str());
                Ok(Outcome::Navigated(to.to_string()))
            }
            other => Ok(other),
        }
    }

    /// What a reply (and pushes before it) led to; live navigation is followed.
    async fn settle(&mut self, resp: Value) -> Result<Outcome, String> {
        if let Some(d) = resp.get("diff") {
            self.merge(d.clone());
        }
        if !resp["live_redirect"].is_object() {
            self.components_gone().await?;
        }
        if resp["live_redirect"].is_object() {
            return self.follow(&resp["live_redirect"]).await;
        }
        if let Some(to) = resp["redirect"]["to"].as_str() {
            return Ok(Outcome::Redirected(to.into()));
        }
        if let Some(to) = resp["live_patch"]["to"].as_str() {
            self.went(to, resp["live_patch"]["kind"].as_str());
            return Ok(Outcome::Patched(to.into()));
        }
        if let Some(redirect) = self.to_follow.take() {
            return self.follow(&redirect).await;
        }
        Ok(self.pushed.take().unwrap_or(Outcome::Stayed))
    }

    /// A `phx-click` with `phx-value-*` values. If the first element with it has a component for
    /// its `phx-target`, that hears it.
    pub async fn click(&mut self, event: &str, values: &[(&str, &str)]) -> Result<Outcome, String> {
        let cid = self.target("phx-click", event, None);
        self.click_at(cid, event, values).await
    }

    /// As [`click`](Self::click), on the first element with it from the one with this id on: for
    /// one of several components of a kind.
    pub async fn click_in(&mut self, id: &str, event: &str, values: &[(&str, &str)]) -> Result<Outcome, String> {
        let cid = self.target("phx-click", event, Some(id));
        self.click_at(cid, event, values).await
    }

    async fn click_at(&mut self, cid: Option<u64>, event: &str, values: &[(&str, &str)]) -> Result<Outcome, String> {
        let value: serde_json::Map<String, Value> = values.iter().map(|(k, v)| (k.to_string(), json!(v))).collect();
        let resp = self.call("event", json!({"type": "click", "event": event, "value": value, "cid": cid})).await?;
        self.settle(resp).await
    }

    /// A `phx-click` sent without waiting for its answer, as a browser goes on while one is
    /// handled: its ref.
    pub async fn click_later(&mut self, event: &str, values: &[(&str, &str)]) -> Result<String, String> {
        let value: serde_json::Map<String, Value> = values.iter().map(|(k, v)| (k.to_string(), json!(v))).collect();
        let (topic, cid) = (self.topic.clone(), self.target("phx-click", event, None));
        self.send(Some(self.join_ref.clone()), &topic, "event", json!({"type": "click", "event": event, "value": value, "cid": cid})).await
    }

    /// A `phx-change` on a form: `form` holds every field, `target` the one
    /// just changed; fields not yet touched are in `unused`.
    pub async fn change(&mut self, event: &str, form: &[(&str, &str)], target: &str, unused: &[&str]) -> Result<Outcome, String> {
        // An item's field (`lines[0][qty]`) is marked in its last part.
        let mark = |name: &str| {
            let (item, field) = name.split_at(name.rfind('[').map_or(0, |i| i + 1));
            format!("{item}_unused_{field}")
        };
        let mut fields: Vec<(String, String)> = unused.iter().map(|u| (mark(u), String::new())).collect();
        fields.extend(form.iter().map(|(k, v)| (k.to_string(), v.to_string())));
        let value = fields.iter().map(|(k, v)| format!("{}={}", encode(k), encode(v))).collect::<Vec<_>>().join("&");
        let cid = self.target("phx-change", event, None);
        let resp = self.call("event", json!({"type": "form", "event": event, "value": value, "meta": {"_target": target}, "cid": cid})).await?;
        self.settle(resp).await
    }

    /// A `phx-submit`.
    pub async fn submit(&mut self, event: &str, form: &[(&str, &str)]) -> Result<Outcome, String> {
        let cid = self.target("phx-submit", event, None);
        let resp = self.call("event", json!({"type": "form", "event": event, "value": urlencode(form), "meta": {}, "cid": cid})).await?;
        self.settle(resp).await
    }

    /// Clicks a `<.navigate to>` link.
    pub async fn navigate(&mut self, to: &str) -> Result<Outcome, String> {
        self.follow(&json!({"to": to})).await
    }

    /// Clicks a `<.patch to>` link.
    pub async fn patch(&mut self, to: &str) -> Result<Outcome, String> {
        let url = format!("http://{}{to}", self.addr);
        let resp = self.call("live_patch", json!({"url": url})).await?;
        if resp["link_redirect"] == true {
            return self.follow(&json!({"to": to})).await;
        }
        match self.settle(resp).await? {
            Outcome::Stayed => {
                self.went(to, None);
                Ok(Outcome::Patched(to.into()))
            }
            // Its `handle_params` went on elsewhere, so it was never at `to`.
            other => Ok(other),
        }
    }

    /// Waits for pushed diffs until the HTML satisfies `pred`, following any
    /// live navigation pushed meanwhile.
    pub async fn wait_until(&mut self, timeout: Duration, pred: impl Fn(&str) -> bool) -> Result<(), String> {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            if pred(&self.html()) {
                return Ok(());
            }
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            if left.is_zero() {
                return Err(format!("timed out; the page is {}", self.html()));
            }
            let m = self.recv(left).await?;
            self.on_push(m);
            match self.to_follow.take() {
                Some(redirect) => drop(self.follow(&redirect).await?),
                None => self.components_gone().await?,
            }
        }
    }

    /// Waits for the node to tell this page to leave it ([`OpenPages::leave`](crate::OpenPages::leave)),
    /// taking pushes meanwhile: why. A stopping node (`"stopping"`) then closes the socket, which
    /// this waits for; one that can't serve (`"cannot-serve"`) leaves it open.
    pub async fn told_to_leave(&mut self, timeout: Duration) -> Result<String, String> {
        if std::mem::take(&mut self.limited) {
            return Ok(Leave::CannotServe.as_str().into());
        }
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            let m = self.recv(left).await?;
            if m.topic == crate::pure::leave::TOPIC && m.event == crate::pure::leave::EVENT {
                let why = m.payload["reason"].as_str().unwrap_or("").to_string();
                if why == Leave::CannotServe.as_str() {
                    return Ok(why);
                }
                let left = deadline.saturating_duration_since(tokio::time::Instant::now());
                return match self.recv(left).await {
                    Err(e) if e == "the server closed the socket" => Ok(why),
                    Err(e) => Err(format!("told to leave ({why}), then: {e}")),
                    Ok(m) => Err(format!("told to leave ({why}), but the socket stayed open: {}", m.encode())),
                };
            }
            self.on_push(m);
        }
    }

    /// Waits for the node to tell this page that it may stay after all
    /// ([`OpenPages::stay`](crate::OpenPages::stay)), taking pushes meanwhile.
    pub async fn told_to_stay(&mut self, timeout: Duration) -> Result<(), String> {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let m = self.recv(deadline.saturating_duration_since(tokio::time::Instant::now())).await?;
            if m.topic == crate::pure::leave::TOPIC && m.event == crate::pure::leave::STAY_EVENT {
                self.limited = false;
                return Ok(());
            }
            self.on_push(m);
        }
    }

    /// The upload ref (the file input's id) of the file input named `name`.
    pub fn upload_ref(&self, name: &str) -> Option<String> {
        attr_after(&self.html(), &format!("name=\"{name}\" accept="), "data-phx-upload-ref").map(String::from)
    }

    /// Chooses `files` in the file input named `name`, as a `phx-change`
    /// (`event`) on its form says, and returns their entry refs.
    pub async fn choose(&mut self, event: &str, name: &str, files: &[TestFile<'_>]) -> Result<Vec<String>, String> {
        let upload_ref = self.upload_ref(name).ok_or_else(|| format!("no file input named {name}"))?;
        let mut refs = Vec::new();
        let metas: Vec<Value> = files
            .iter()
            .map(|f| {
                let r = self.next_file.to_string();
                self.next_file += 1;
                refs.push(r.clone());
                json!({"path": name, "ref": r, "name": f.name, "relative_path": "", "type": f.media_type, "size": f.content.len(), "last_modified": 0})
            })
            .collect();
        let cid = self.target("phx-change", event, None);
        let resp = self.call("event", json!({"type": "form", "event": event, "value": "", "meta": {"_target": name}, "uploads": {upload_ref: metas}, "cid": cid})).await?;
        self.settle(resp).await?;
        Ok(refs)
    }

    /// Chooses `files` for an upload that goes elsewhere
    /// ([`LiveContext::allow_external_upload`](crate::LiveContext::allow_external_upload)), and
    /// says they've got there, sending none: what the uploader was given for each (as JSON), or
    /// the refusals.
    pub async fn upload_elsewhere(&mut self, event: &str, name: &str, files: &[TestFile<'_>]) -> Result<Result<Vec<Value>, Vec<(String, String)>>, String> {
        let refs = self.choose(event, name, files).await?;
        let started = match self.preflight(name, &refs, files).await? {
            Ok(t) => t,
            Err(errors) => return Ok(Err(errors)),
        };
        for r in &refs {
            self.progress(name, r, 100).await?;
        }
        Ok(Ok(started.iter().map(|(_, how, _)| serde_json::from_str(how).unwrap_or(Value::Null)).collect()))
    }

    /// The preflight for chosen files: their tokens by entry ref, or the
    /// errors (entry ref and reason) the server refused them with.
    pub async fn preflight(&mut self, name: &str, refs: &[String], files: &[TestFile<'_>]) -> Result<Result<Vec<(String, String, usize)>, Vec<(String, String)>>, String> {
        let upload_ref = self.upload_ref(name).ok_or_else(|| format!("no file input named {name}"))?;
        let entries: Vec<Value> =
            refs.iter().zip(files).map(|(r, f)| json!({"ref": r, "name": f.name, "relative_path": "", "type": f.media_type, "size": f.content.len(), "last_modified": 0})).collect();
        let resp = self.call("allow_upload", json!({"ref": upload_ref, "entries": entries})).await?;
        if let Some(d) = resp.get("diff") {
            self.merge(d.clone());
        }
        if let Some(errors) = resp["error"].as_array() {
            return Ok(Err(errors.iter().map(|e| (e[0].as_str().unwrap_or("").to_string(), e[1].as_str().unwrap_or("").to_string())).collect()));
        }
        let chunk = resp["config"]["chunk_size"].as_u64().unwrap_or(64_000) as usize;
        let token = |r: &String| resp["entries"][r].as_str().map_or_else(|| resp["entries"][r].to_string(), String::from);
        Ok(Ok(refs.iter().map(|r| (r.clone(), token(r), chunk)).collect()))
    }

    /// Joins entry `entry_ref`'s `lvu:` channel with `token`, returning
    /// the channel's join ref.
    pub async fn join_upload(&mut self, entry_ref: &str, token: &str) -> Result<String, String> {
        let topic = format!("lvu:{entry_ref}");
        let jr = self.take_ref();
        let m = ChanMsg { join_ref: Some(jr.clone()), msg_ref: Some(jr.clone()), topic: topic.clone(), event: "phx_join".into(), payload: json!({"token": token}) };
        self.ws.send(Message::Text(m.encode().into())).await.map_err(|e| e.to_string())?;
        loop {
            let r = self.recv(TIMEOUT).await?;
            if r.topic == topic && r.msg_ref.as_deref() == Some(jr.as_str()) {
                return if r.payload["status"] == "ok" { Ok(jr) } else { Err(format!("upload join refused: {}", r.payload["response"])) };
            }
            self.on_push(r);
        }
    }

    /// Sends one chunk on an upload's channel, as a binary frame, and waits
    /// for its reply.
    pub async fn send_chunk(&mut self, entry_ref: &str, join_ref: &str, data: &[u8]) -> Result<(), String> {
        let topic = format!("lvu:{entry_ref}");
        let r = self.take_ref();
        let push = crate::pure::upload::BinaryPush { join_ref: join_ref.into(), msg_ref: r.clone(), topic: topic.clone(), event: "chunk".into(), payload: data.to_vec() };
        self.ws.send(Message::Binary(crate::pure::upload::encode_binary(&push).into())).await.map_err(|e| e.to_string())?;
        loop {
            let m = self.recv(TIMEOUT).await?;
            if m.topic == topic && m.msg_ref.as_deref() == Some(r.as_str()) {
                return if m.payload["status"] == "ok" { Ok(()) } else { Err(format!("chunk refused: {}", m.payload["response"])) };
            }
            self.on_push(m);
        }
    }

    /// Reports an entry's progress (0 to 100), as the client does after
    /// each chunk.
    pub async fn progress(&mut self, name: &str, entry_ref: &str, progress: u64) -> Result<(), String> {
        let upload_ref = self.upload_ref(name).ok_or_else(|| format!("no file input named {name}"))?;
        let resp = self.call("progress", json!({"event": null, "ref": upload_ref, "entry_ref": entry_ref, "progress": progress})).await?;
        self.settle(resp).await.map(|_| ())
    }

    /// Uploads `files` through the file input named `name`, as the client
    /// does: chooses them (`event` is its form's `phx-change`), preflights
    /// them, and sends each in chunks on its own channel, with progress.
    /// `Err` holds the preflight's refusals (entry ref and reason).
    pub async fn upload(&mut self, event: &str, name: &str, files: &[TestFile<'_>]) -> Result<Result<(), Vec<(String, String)>>, String> {
        let refs = self.choose(event, name, files).await?;
        let tokens = match self.preflight(name, &refs, files).await? {
            Ok(t) => t,
            Err(errors) => return Ok(Err(errors)),
        };
        for ((entry_ref, token, chunk), f) in tokens.iter().zip(files) {
            let jr = self.join_upload(entry_ref, token).await?;
            let total = f.content.len().max(1);
            let mut sent = 0;
            for part in f.content.chunks(*chunk) {
                self.send_chunk(entry_ref, &jr, part).await?;
                sent += part.len();
                self.progress(name, entry_ref, (sent * 100 / total) as u64).await?;
            }
            if f.content.is_empty() {
                self.progress(name, entry_ref, 100).await?;
            }
        }
        Ok(Ok(()))
    }

    /// A heartbeat, answered by the server.
    pub async fn heartbeat(&mut self) -> Result<(), String> {
        let r = self.send(None, "phoenix", "heartbeat", json!({})).await?;
        loop {
            let m = self.recv(TIMEOUT).await?;
            if m.topic == "phoenix" && m.msg_ref.as_deref() == Some(r.as_str()) {
                return if m.payload["status"] == "ok" { Ok(()) } else { Err(m.payload.to_string()) };
            }
            self.on_push(m);
        }
    }
}
