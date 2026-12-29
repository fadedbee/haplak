//! Shared by the cluster tests: an app holding an `Auth`, a private page, a three-node
//! cluster serving the pages over HTTP, and HTTP helpers.
#![allow(dead_code)]

use haplak_db::{Database, DbConfig, Models};
use haplak_auth::{Auth, AuthConfig, HasAuth, public_pages, require_user, user_pages, web, who};
pub use haplak_view::testing::http;
use haplak_view::{ClientAddr, I18n, Live, LiveContext, LiveSession, LiveView, Params, Refusal, Rendered, SessionCookie, Template};
use std::net::SocketAddr;
use std::sync::Arc;

pub const SECRET: &[u8] = b"haplak-auth test secret, 32+ bytes long";

pub struct App {
    pub auth: Auth,
}

impl HasAuth for App {
    fn auth(&self) -> &Auth {
        &self.auth
    }
}

/// A page only a logged-in user may see.
#[derive(Template)]
#[template("tests/private.heex")]
struct Private {
    name: String,
}

#[haplak_view::async_trait]
impl LiveView<App> for Private {
    async fn mount(ctx: &mut LiveContext<App>, _: &Params) -> Result<Self, Refusal> {
        let user = ctx.state().auth().user(ctx.session()).await;
        Ok(Private { name: user.map_or_else(|| "nobody".into(), |u| u.name().to_string()) })
    }

    fn render(&self, ctx: &LiveContext<App>) -> Rendered {
        ctx.render(self)
    }
}

pub fn free_port() -> u16 {
    loop {
        let udp = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let port = udp.local_addr().unwrap().port();
        if std::net::TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
}

/// Three nodes, each with its database opened (at once: recording the schema needs a
/// quorum) and its pages served on an ephemeral port.
pub async fn cluster(name: &str) -> (std::path::PathBuf, Vec<SocketAddr>) {
    let (dir, addrs, _) = cluster_with(name, AuthConfig::default()).await;
    (dir, addrs)
}

/// As [`cluster`], with `config`, also returning each node's app.
pub async fn cluster_with(name: &str, config: AuthConfig) -> (std::path::PathBuf, Vec<SocketAddr>, Vec<Arc<App>>) {
    let (dir, addrs, apps, _) = cluster_mail(name, config, None).await;
    (dir, addrs, apps)
}

/// As [`cluster_with`], and with `mail`, email on: each node queues emails and runs a
/// worker sending them to the one in-memory transport.
pub async fn cluster_mail(name: &str, config: AuthConfig, mail: Option<haplak_mail::Memory>) -> (std::path::PathBuf, Vec<SocketAddr>, Vec<Arc<App>>, Vec<haplak_mail::Deliverer>) {
    let dir = std::env::temp_dir().join(format!("haplak-auth-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let peers: Vec<haplak_consensus::Peer> = (0..3).map(|i| haplak_consensus::Peer::new(i, ([127, 0, 0, 1], free_port()).into())).collect();
    let opening: Vec<_> = (0..3u16)
        .map(|i| {
            let (dir, peers) = (dir.clone(), peers.clone());
            tokio::task::spawn_blocking(move || {
                let node = haplak_consensus::spawn(haplak_consensus::NodeConfig { id: i, peers, data_dir: Some(dir.join(format!("n{i}"))), quiet: true, secret: Some(haplak_consensus::TEST_SECRET.into()), ..Default::default() })
                    .unwrap();
                let models = haplak_auth::models(Models::new()).unwrap();
                Database::open(node, models, DbConfig { path: dir.join(format!("n{i}.redb")), ..DbConfig::default() }).unwrap()
            })
        })
        .collect();
    let (mut addrs, mut apps, mut workers) = (Vec::new(), Vec::new(), Vec::new());
    for opened in opening {
        let db = Arc::new(opened.await.unwrap());
        let sessions = SessionCookie::new(SECRET, "session");
        let i18n = Arc::new(I18n::new(&[haplak_view::CATALOGUE, haplak_auth::CATALOGUE], "en-GB").unwrap());
        let mut auth = Auth::new(db.clone(), sessions.clone(), SECRET, config.clone());
        if let Some(memory) = &mail {
            auth = auth.with_mail(i18n.clone());
            workers.push(haplak_mail::deliver(db, Arc::new(memory.clone()), "Test <test@example.com>".into()));
        }
        let app = Arc::new(App { auth });
        apps.push(app.clone());
        let live = Live::new(app.clone(), SECRET)
            .i18n(i18n)
            .session_cookie(sessions)
            .who(who)
            .live_session(public_pages(LiveSession::new("public")))
            .live_session(user_pages(LiveSession::new("users").on_mount(require_user)).live::<Private>("/private"));
        let routes = web::router(app, &live);
        let router = live.router_with(routes);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        addrs.push(listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, router.into_make_service_with_connect_info::<ClientAddr>()).await });
    }
    (dir, addrs, apps, workers)
}

/// The CSRF token of a page (from its `<meta name="csrf-token">`).
pub async fn csrf(addr: SocketAddr, path: &str) -> String {
    let page = http(addr, "GET", path, None, &[]).await.unwrap();
    assert_eq!(page.status, 200, "{path}: {}", page.body);
    let start = page.body.find("name=\"csrf-token\" content=\"").expect("a csrf meta tag") + 27;
    page.body[start..].split('"').next().unwrap().to_string()
}

pub async fn post(addr: SocketAddr, path: &str, form: &[(&str, &str)]) -> haplak_view::testing::HttpReply {
    let token = csrf(addr, path).await;
    let mut fields = vec![("_csrf_token", token.as_str())];
    fields.extend_from_slice(form);
    http(addr, "POST", path, None, &fields).await.unwrap()
}

pub fn session_cookie(reply: &haplak_view::testing::HttpReply) -> String {
    format!("session={}", reply.cookie("session").expect("a session cookie"))
}

/// Whether `cookie` gets the private page on `addr` (or is sent to log in), waiting up to a
/// few seconds for the node to agree with `expect` (it may not have applied a change yet).
pub async fn private_page_is(addr: SocketAddr, cookie: &str, expect: bool) -> bool {
    for _ in 0..200 {
        let page = http(addr, "GET", "/private", Some(cookie), &[]).await.unwrap();
        let ok = page.status == 200 && page.body.contains("Hello ");
        if ok == expect {
            return true;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    false
}

pub async fn post_with(addr: SocketAddr, cookie: &str, path: &str, form: &[(&str, &str)]) -> haplak_view::testing::HttpReply {
    let token = csrf(addr, "/login").await;
    let mut fields = vec![("_csrf_token", token.as_str())];
    fields.extend_from_slice(form);
    http(addr, "POST", path, Some(cookie), &fields).await.unwrap()
}


/// User `name`'s id, as node `app` has them (linearisably).
pub fn id_of(app: &App, name: &str) -> u64 {
    let name = name.to_string();
    app.auth.db.read(haplak_db::Freshness::Latest, move |tx| tx.get_by(haplak_auth::pure::models::UserIndex::username, &name)).unwrap().map(|u: haplak_auth::User| u.id).expect("such a user")
}

/// Request headers carrying `cookie`.
pub fn cookie_header(cookie: &str) -> axum::http::HeaderMap {
    [(axum::http::header::COOKIE, cookie.parse().unwrap())].into_iter().collect()
}

/// A form posted by a client that says it asked `host`: where it is sent on to.
pub async fn post_as_host(addr: SocketAddr, host: &str, cookie: Option<&str>, path: &str, form: &[(&str, &str)]) -> String {
    let token = csrf(addr, "/login").await;
    let mut fields = vec![("_csrf_token", token.as_str())];
    fields.extend_from_slice(form);
    let reply = as_host(addr, host, "POST", cookie, path, &haplak_view::testing::urlencode(&fields)).await;
    let location = reply.lines().find_map(|l| l.strip_prefix("location: ")).unwrap_or_else(|| panic!("no redirect: {reply}"));
    location.to_string()
}

/// A request that says it is to `host`: the whole reply.
pub async fn as_host(addr: SocketAddr, host: &str, method: &str, cookie: Option<&str>, path: &str, body: &str) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let cookie = cookie.map(|c| format!("Cookie: {c}\r\n")).unwrap_or_default();
    let length = body.len();
    let request = format!("{method} {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n{cookie}Content-Type: application/x-www-form-urlencoded\r\nContent-Length: {length}\r\n\r\n{body}");
    let mut tcp = tokio::net::TcpStream::connect(addr).await.unwrap();
    tcp.write_all(request.as_bytes()).await.unwrap();
    let mut reply = String::new();
    tcp.read_to_string(&mut reply).await.unwrap();
    reply
}
