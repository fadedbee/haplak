//! haplak-mux end to end, on one machine: two real Haplak apps (`shop`, with HTTPS, and
//! `blog`, without), each a single-node cluster on loopback ports of its own behind the mux,
//! as on a shared host. Then the same with certificates ordered from Pebble through the
//! mux's DNS (skipped, saying so, without Pebble).

use haplak::axum::Router;
use haplak::axum::extract::Request;
use haplak::axum::routing::get;
use haplak::db::Models;
use haplak_config::RouteConfig;
use haplak_mux::listeners::Listeners;
use haplak_mux::{Mux, MuxConfig};
use serde_json::{Value, json};
use std::net::{SocketAddr, TcpListener, UdpSocket};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

fn test_dir(what: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("haplak-mux-{what}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A block of ten ports, free now: the peer and DNS ports for TCP and UDP, HTTP and HTTPS
/// for TCP, and the first claimed port's.
fn free_block() -> u16 {
    let mut seed = std::process::id() as u64 * 7919 + Instant::now().elapsed().subsec_nanos() as u64;
    loop {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        let base = 40000 + (seed >> 33) as u16 % 2000 * 10;
        let tcp: Vec<_> = (0..5).map(|n| TcpListener::bind(("127.0.0.1", base + n))).collect();
        let udp: Vec<_> = [0, 3].iter().map(|n| UdpSocket::bind(("127.0.0.1", base + n))).collect();
        if tcp.iter().all(Result::is_ok) && udp.iter().all(Result::is_ok) {
            return base;
        }
    }
}

/// A single-node app `name` serving zone `zone` from the block at `base`, behind the mux
/// (`proxy_protocol`), with `tls` if given; its config.
fn config(dir: &Path, name: &str, zone: &str, base: u16, tls: Option<Value>) -> haplak::Config {
    let local = |n: u16| format!("127.0.0.1:{}", base + n);
    let mut c = json!({
        "node": {"id": 0, "cluster": name, "quiet": std::env::var("MUX_LOUD").is_err(), "secret": "a node secret for tests, long enough", "data_dir": dir.join(name),
                 "peers": [{"id": 0, "addr": local(0)}], "dns": {"zone": zone, "listen": [local(3)]}},
        "db": {"path": dir.join(format!("{name}.redb"))},
        "http": local(1),
        "secret_file": dir.join("secret"),
        "proxy_protocol": true,
    });
    if let Some(tls) = tls {
        c["https"] = json!(local(2));
        c["tls"] = tls;
    }
    serde_json::from_value(c).unwrap()
}

/// Writes the app's `route.json` under `routes`, as its package's install script does with
/// `shop route`.
fn install_route(routes: &Path, config: &haplak::Config) -> RouteConfig {
    let route = RouteConfig::of_config(&serde_json::to_value(config).unwrap()).unwrap();
    let dir = routes.join(&route.package);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("route.json"), serde_json::to_string_pretty(&route).unwrap()).unwrap();
    route
}

/// Starts the app: `/` says its name, `/who` the client's address it sees.
async fn start(name: &'static str, config: haplak::Config) -> haplak::Running {
    let router = move |_: &haplak::Context| Ok(Router::new().route("/", get(move || async move { name })).route("/who", get(|r: Request| async move { haplak::view::client_addr(r.extensions()).map(|a| a.to_string()).unwrap_or_default() })));
    haplak::App::new(Models::new()).start(config, router).await.unwrap()
}

/// The mux's addresses, once it serves.
struct Addrs {
    https: SocketAddr,
    http: SocketAddr,
    dns_tcp: SocketAddr,
    dns_udp: SocketAddr,
}

fn mux_config(dir: &Path) -> MuxConfig {
    let any: SocketAddr = "127.0.0.1:0".parse().unwrap();
    MuxConfig { routes_dir: dir.join("routes"), state_dir: dir.join("state"), listen_https: any, listen_http: any, listen_dns: any, sniff_timeout_ms: 2000, ..MuxConfig::default() }
}

fn bind(config: &MuxConfig) -> (Listeners, Addrs) {
    let l = Listeners::bind(config).unwrap();
    let addrs = Addrs { https: l.https[0].local_addr().unwrap(), http: l.http[0].local_addr().unwrap(), dns_tcp: l.dns_tcp[0].local_addr().unwrap(), dns_udp: l.dns_udp[0].local_addr().unwrap() };
    (l, addrs)
}

/// Sends `request` (and nothing before it) to `addr`; everything sent back, and the
/// address the connection came from.
async fn exchange(addr: SocketAddr, request: &[u8]) -> (String, SocketAddr) {
    let (out, me) = exchange_bytes(addr, request).await;
    (String::from_utf8_lossy(&out).into_owned(), me)
}

async fn exchange_bytes(addr: SocketAddr, request: &[u8]) -> (Vec<u8>, SocketAddr) {
    let mut s = TcpStream::connect(addr).await.unwrap();
    let me = s.local_addr().unwrap();
    s.write_all(request).await.unwrap();
    let mut out = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(10), s.read_to_end(&mut out)).await;
    (out, me)
}

fn get_for(host: &str, path: &str) -> Vec<u8> {
    format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n").into_bytes()
}

/// A DNS query for `name`, type `kind`.
fn query(name: &str, kind: u16) -> Vec<u8> {
    let mut q = vec![0x12, 0x34, 0x01, 0x00, 0, 1, 0, 0, 0, 0, 0, 0];
    for label in name.split('.') {
        q.push(label.len() as u8);
        q.extend_from_slice(label.as_bytes());
    }
    q.push(0);
    q.extend_from_slice(&kind.to_be_bytes());
    q.extend_from_slice(&[0, 1]);
    q
}

/// The answer's response code and number of answers, over UDP.
fn ask_udp(server: SocketAddr, name: &str) -> (u8, u16) {
    let s = UdpSocket::bind("127.0.0.1:0").unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    s.send_to(&query(name, 1), server).unwrap();
    let mut buf = [0u8; 4096];
    let (n, _) = s.recv_from(&mut buf).unwrap();
    assert_eq!(&buf[..2], &[0x12, 0x34], "the query's id");
    let _ = n;
    (buf[3] & 0x0f, u16::from_be_bytes([buf[6], buf[7]]))
}

/// The same, over TCP.
fn ask_tcp(server: SocketAddr, name: &str) -> (u8, u16) {
    use std::io::{Read, Write};
    let mut s = std::net::TcpStream::connect(server).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let q = query(name, 1);
    let mut framed = (q.len() as u16).to_be_bytes().to_vec();
    framed.extend_from_slice(&q);
    s.write_all(&framed).unwrap();
    let mut len = [0u8; 2];
    s.read_exact(&mut len).unwrap();
    let mut buf = vec![0u8; u16::from_be_bytes(len) as usize];
    s.read_exact(&mut buf).unwrap();
    (buf[3] & 0x0f, u16::from_be_bytes([buf[6], buf[7]]))
}

/// Waits until `cond` holds (each app's DNS needs its node to be up first).
async fn eventually(secs: u64, what: &str, mut cond: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(secs);
    while !cond() {
        assert!(Instant::now() < deadline, "timed out waiting until {what}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

const NOERROR: u8 = 0;
const SERVFAIL: u8 = 2;
const REFUSED: u8 = 5;

#[tokio::test(flavor = "multi_thread")]
async fn two_apps_share_a_host_behind_the_mux() {
    let dir = test_dir("two");
    std::fs::write(dir.join("secret"), "a test secret, long enough to sign with").unwrap();
    // shop has a certificate already (self-signed, for its zone and a name outside it), so
    // no ACME server is needed; its ACME server can't be reached, so it orders nothing.
    let cert = rcgen::generate_simple_self_signed(vec!["shop.test".to_string(), "shop.example.org".to_string()]).unwrap();
    let state = dir.join("shop-tls");
    std::fs::create_dir_all(&state).unwrap();
    std::fs::write(state.join("privkey.pem"), cert.signing_key.serialize_pem()).unwrap();
    std::fs::write(state.join("fullchain.pem"), cert.cert.pem()).unwrap();
    let directory = "https://127.0.0.1:1/directory";
    std::fs::write(state.join("directory"), format!("{directory}\n")).unwrap();
    let tls = json!({"agree_tos": true, "names": ["shop.test", "shop.example.org"], "node_name": false, "directory": directory, "state_dir": state});

    let (shop_base, blog_base) = (free_block(), free_block());
    let shop_config = config(&dir, "shop", "shop.test", shop_base, Some(tls));
    let blog_config = config(&dir, "blog", "blog.test", blog_base, None);
    let routes = dir.join("routes");
    let shop_route = install_route(&routes, &shop_config);
    assert_eq!(shop_route.names, ["shop.example.org"]);
    install_route(&routes, &blog_config);
    let shop = start("shop", shop_config).await;
    let blog = start("blog", blog_config).await;

    let config = mux_config(&dir);
    let (listeners, mux_at) = bind(&config);
    let mux = Mux::new(config).unwrap();
    tokio::spawn(haplak_mux::serve(mux.clone(), listeners));

    // HTTPS, routed by the server name, decrypted only by the app: either of shop's names.
    let mut roots = haplak_tls::rustls::RootCertStore::empty();
    roots.add(cert.cert.der().clone()).unwrap();
    for name in ["shop.test", "shop.example.org"] {
        let roots = roots.clone();
        let (_, reply) = tokio::task::spawn_blocking(move || haplak_tls::testing::tls_exchange(mux_at.https, name, &roots, &get_for(name, "/"))).await.unwrap().unwrap();
        let reply = String::from_utf8_lossy(&reply);
        assert!(reply.starts_with("HTTP/1.1 200") && reply.ends_with("shop"), "{name}: {reply}");
    }
    // blog has no HTTPS: its name goes nowhere, not to shop.
    let roots2 = roots.clone();
    assert!(tokio::task::spawn_blocking(move || haplak_tls::testing::tls_exchange(mux_at.https, "blog.test", &roots2, b"x")).await.unwrap().is_err());

    // HTTP, routed by Host; the app sees the client's own address, from the PROXY header.
    let (reply, me) = exchange(mux_at.http, &get_for("blog.test", "/who")).await;
    assert!(reply.starts_with("HTTP/1.1 200") && reply.ends_with(&me.to_string()), "{me}: {reply}");
    let (reply, _) = exchange(mux_at.http, &get_for("www.blog.test", "/")).await;
    assert!(reply.ends_with("blog"), "any name in the zone: {reply}");
    // shop's plain HTTP sends visitors to HTTPS on 443, where the mux is.
    let (reply, _) = exchange(mux_at.http, &get_for("shop.test", "/basket")).await;
    assert!(reply.starts_with("HTTP/1.1 308") && reply.contains("location: https://shop.test/basket\r\n"), "{reply}");
    // A name no app claims, without a fallback.
    let (reply, _) = exchange(mux_at.http, &get_for("nobody.test", "/")).await;
    assert!(reply.starts_with("HTTP/1.1 421 Misdirected Request"), "{reply}");

    // DNS, routed by the question's name, over UDP and TCP.
    eventually(30, "both apps' DNS answers", || ask_udp(mux_at.dns_udp, "node0.shop.test") == (NOERROR, 1) && ask_udp(mux_at.dns_udp, "node0.blog.test") == (NOERROR, 1)).await;
    assert_eq!(ask_tcp(mux_at.dns_tcp, "node0.shop.test"), (NOERROR, 1));
    assert_eq!(ask_udp(mux_at.dns_udp, "nobody.test").0, REFUSED);
    assert_eq!(ask_tcp(mux_at.dns_tcp, "nobody.test").0, REFUSED);

    // A conflicting route (a typo'd zone, say) is refused as a whole, and the routes in use
    // stay; once it's gone, a reload takes the rest.
    let typo = haplak_config::RouteConfig { package: "typo".into(), zone: "blog.test".into(), port_base: blog_base + 100, ..shop_route.clone() };
    let mut typo = typo;
    typo.http = format!("127.0.0.1:{}", blog_base + 101).parse().unwrap();
    typo.https = None;
    typo.dns = None;
    std::fs::create_dir_all(routes.join("typo")).unwrap();
    std::fs::write(routes.join("typo/route.json"), serde_json::to_string(&typo).unwrap()).unwrap();
    let refused = mux.reload().unwrap_err();
    assert!(refused.contains("blog's zone blog.test and typo's zone blog.test overlap"), "{refused}");
    assert_eq!(haplak_mux::serve::refused(&dir.join("state")).as_deref(), Some(refused.as_str()));
    let (reply, _) = exchange(mux_at.http, &get_for("blog.test", "/")).await;
    assert!(reply.ends_with("blog"), "still served: {reply}");
    std::fs::remove_dir_all(routes.join("typo")).unwrap();
    assert_eq!(mux.reload(), Ok(2));
    assert_eq!(haplak_mux::serve::refused(&dir.join("state")), None);

    // `status`'s check of each node.
    for r in mux.table().routes() {
        let code = tokio::task::spawn_blocking({
            let r = r.clone();
            move || haplak_mux::serve::up(&r)
        })
        .await
        .unwrap();
        assert!(matches!(code, Ok(200 | 503)), "{}: {code:?}", r.package);
    }

    shop.stop().await.unwrap();
    blog.stop().await.unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

/// A port claimed whole (a mail server's 25) goes to the app that claims it, by port alone,
/// with a PROXY header, so the app sees the client's own address.
#[tokio::test(flavor = "multi_thread")]
async fn a_port_claimed_whole_goes_to_its_app() {
    let dir = test_dir("ports");
    std::fs::write(dir.join("secret"), "a test secret, long enough to sign with").unwrap();
    let base = free_block();
    let mut mail = config(&dir, "mail", "mail.test", base, None);
    mail.ports.insert(25, format!("127.0.0.1:{}", base + 4).parse().unwrap());
    let route = install_route(&dir.join("routes"), &mail);
    assert_eq!(route.block().len(), 20);
    // Its "SMTP" says who it thinks the client is.
    let router = |ctx: &haplak::Context| {
        let at = ctx.config.port_addr(25).expect("claimed");
        ctx.serve_tcp(at, haplak::TcpLimits { total: 10, per_network: 10 }, |mut stream, client| async move {
            let _ = stream.write_all(format!("220 you are {client}\r\n").as_bytes()).await;
        })?;
        Ok(Router::new())
    };
    let running = haplak::App::new(Models::new()).start(mail, router).await.unwrap();

    let mut config = mux_config(&dir);
    config.listen_ports.insert(25, "127.0.0.1:0".parse().unwrap());
    let listeners = Listeners::bind(&config).unwrap();
    let port_25 = listeners.ports[0].1.local_addr().unwrap();
    tokio::spawn(haplak_mux::serve(Mux::new(config).unwrap(), listeners));
    // From another loopback address, as from another host.
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket.bind("127.0.0.2:0".parse().unwrap()).unwrap();
    let mut s = socket.connect(port_25).await.unwrap();
    let me = s.local_addr().unwrap();
    let mut said = String::new();
    let _ = tokio::time::timeout(Duration::from_secs(10), s.read_to_string(&mut said)).await;
    assert_eq!(said, format!("220 you are {me}\r\n"));
    assert_eq!(me.ip().to_string(), "127.0.0.2");
    running.stop().await.unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

/// Names no app claims go to the fallbacks (an nginx moved to other ports, say), with a
/// PROXY header only if asked for.
#[tokio::test(flavor = "multi_thread")]
async fn names_no_app_claims_go_to_the_fallbacks() {
    let dir = test_dir("fallback");
    std::fs::create_dir_all(dir.join("routes")).unwrap();
    // A fallback that answers with what it was sent.
    let fallback = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let fallback_at = fallback.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let (mut s, _) = fallback.accept().await.unwrap();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 4096];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let _ = s.write_all(&buf[..n]).await;
            });
        }
    });
    for proxy in [false, true] {
        let mut config = mux_config(&dir);
        config.fallback.http = Some(fallback_at);
        config.fallback.https = Some(fallback_at);
        config.fallback_proxy_protocol = proxy;
        let (listeners, mux_at) = bind(&config);
        tokio::spawn(haplak_mux::serve(Mux::new(config).unwrap(), listeners));
        let request = get_for("nginx.example", "/");
        let (echo, me) = exchange_bytes(mux_at.http, &request).await;
        let header = haplak_config::pure::proxy::encode(me, mux_at.http);
        let expected = if proxy { [header, request.clone()].concat() } else { request.clone() };
        assert_eq!(echo, expected, "proxy: {proxy}");
        // TLS without a server name, too.
        let hello = [0x16, 0x03, 0x01, 0x00, 0x04, 0x01, 0x00, 0x00, 0x00];
        let (echo, _) = exchange_bytes(mux_at.https, &hello).await;
        assert!(echo.ends_with(&hello), "proxy: {proxy}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A web server that names no app's, and says back whatever it's sent.
async fn echo_server() -> SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = listener.accept().await {
            tokio::spawn(async move {
                let (mut r, mut w) = s.split();
                let _ = tokio::io::copy(&mut r, &mut w).await;
            });
        }
    });
    addr
}

/// A connection to the mux from `ip`, which has sent a request and had it echoed: `None` if it
/// was closed instead.
async fn connected(mux: SocketAddr, ip: &str) -> Option<TcpStream> {
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket.bind(format!("{ip}:0").parse().unwrap()).unwrap();
    let mut s = socket.connect(mux).await.ok()?;
    let request = get_for("nginx.example", "/");
    s.write_all(&request).await.ok()?;
    let mut echo = vec![0; request.len()];
    let read = tokio::time::timeout(Duration::from_secs(10), s.read_exact(&mut echo)).await.expect("an echo, or an end");
    read.is_ok().then_some(s)
}

#[tokio::test(flavor = "multi_thread")]
async fn only_so_many_connections_are_open_at_once() {
    let dir = test_dir("connections");
    std::fs::create_dir_all(dir.join("routes")).unwrap();
    let mut config = mux_config(&dir);
    (config.max_connections, config.max_per_network) = (3, 2);
    config.fallback.http = Some(echo_server().await);
    let (listeners, at) = bind(&config);
    tokio::spawn(haplak_mux::serve(Mux::new(config).unwrap(), listeners));

    let first = connected(at.http, "127.0.0.1").await.expect("the first");
    let _second = connected(at.http, "127.0.0.1").await.expect("the second");
    assert!(connected(at.http, "127.0.0.1").await.is_none(), "a third from one network");
    let _other = connected(at.http, "127.0.0.2").await.expect("one from another");
    assert!(connected(at.http, "127.0.0.3").await.is_none(), "a fourth in all");
    drop(first);
    let deadline = Instant::now() + Duration::from_secs(10);
    while connected(at.http, "127.0.0.3").await.is_none() {
        assert!(Instant::now() < deadline, "there's room once one has closed");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_connection_that_says_nothing_is_closed_in_the_end() {
    let dir = test_dir("idle");
    std::fs::create_dir_all(dir.join("routes")).unwrap();
    let mut config = mux_config(&dir);
    config.idle_timeout_ms = 1000;
    config.fallback.http = Some(echo_server().await);
    let (listeners, at) = bind(&config);
    tokio::spawn(haplak_mux::serve(Mux::new(config).unwrap(), listeners));

    let mut quiet = connected(at.http, "127.0.0.1").await.unwrap();
    let mut busy = connected(at.http, "127.0.0.1").await.unwrap();
    let started = Instant::now();
    let closed = tokio::spawn(async move {
        let ended = tokio::time::timeout(Duration::from_secs(10), quiet.read(&mut [0; 1])).await.expect("it's closed");
        assert!(!matches!(ended, Ok(1..)));
        started.elapsed()
    });
    // For three times as long as the quiet one has.
    while started.elapsed() < Duration::from_secs(3) {
        busy.write_all(b"x").await.unwrap();
        assert_eq!(busy.read_u8().await.unwrap(), b'x');
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let after = closed.await.unwrap();
    assert!(after >= Duration::from_millis(700) && after < Duration::from_secs(3), "{after:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// An app that's stopped: resolvers are told at once, and visitors wait for it to restart, but
/// not for long.
#[tokio::test(flavor = "multi_thread")]
async fn an_app_that_is_stopped() {
    let dir = test_dir("stopped");
    let base = free_block();
    let blog = config(&dir, "blog", "blog.test", base, None);
    install_route(&dir.join("routes"), &blog);
    let mut config = mux_config(&dir);
    (config.restart_wait_ms, config.dns_timeout_ms) = (1000, 5000);
    let (listeners, at) = bind(&config);
    tokio::spawn(haplak_mux::serve(Mux::new(config).unwrap(), listeners));

    let started = Instant::now();
    let asked = tokio::task::spawn_blocking(move || (ask_udp(at.dns_udp, "node0.blog.test"), ask_tcp(at.dns_tcp, "node0.blog.test")));
    assert_eq!(asked.await.unwrap(), ((SERVFAIL, 0), (SERVFAIL, 0)));
    assert!(started.elapsed() < Duration::from_millis(900), "at once: {:?}", started.elapsed());

    // It never comes back: closed, with nothing said.
    let started = Instant::now();
    assert_eq!(exchange(at.http, &get_for("blog.test", "/")).await.0, "");
    let after = started.elapsed();
    assert!(after >= Duration::from_millis(1000) && after < Duration::from_secs(5), "{after:?}");

    // It's back in time: the visitor gets its answer.
    let visit = tokio::spawn(async move { exchange(at.http, &get_for("blog.test", "/")).await.0 });
    tokio::time::sleep(Duration::from_millis(400)).await;
    let app = tokio::net::TcpListener::bind(("127.0.0.1", base + 1)).await.unwrap();
    let (mut s, _) = app.accept().await.unwrap();
    s.write_all(b"here again").await.unwrap();
    drop(s);
    assert_eq!(visit.await.unwrap(), "here again");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn dns_queries_past_the_limit_are_dropped() {
    let dir = test_dir("queries");
    std::fs::create_dir_all(dir.join("routes")).unwrap();
    // A DNS server that answers nothing about "slow", and says back anything else.
    let server = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let mut config = mux_config(&dir);
    config.fallback.dns = Some(server.local_addr().unwrap());
    (config.max_dns_queries, config.dns_timeout_ms) = (2, 1000);
    tokio::spawn(async move {
        let mut buf = [0; 5000];
        while let Ok((n, from)) = server.recv_from(&mut buf).await {
            if !buf[..n].windows(4).any(|w| w == b"slow") {
                let _ = server.send_to(&buf[..n], from).await;
            }
        }
    });
    let (listeners, at) = bind(&config);
    tokio::spawn(haplak_mux::serve(Mux::new(config).unwrap(), listeners));

    let client = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    client.connect(at.dns_udp).await.unwrap();
    // Whether the server answers it. (Those given up are answered too, by the mux.)
    let answered = async |message: &[u8]| {
        client.send(message).await.unwrap();
        let answer = async {
            let mut buf = [0; 5000];
            while client.recv(&mut buf).await.unwrap() != message.len() || &buf[..message.len()] != message {}
        };
        tokio::time::timeout(Duration::from_millis(400), answer).await.is_ok()
    };
    let (slow, quick) = (query("slow.example", 1), query("quick.example", 1));
    client.send(&slow).await.unwrap();
    assert!(answered(&quick).await, "one waits: there's room for another");
    client.send(&slow).await.unwrap();
    assert!(!answered(&quick).await, "two wait");
    tokio::time::sleep(Duration::from_millis(1000)).await;
    assert!(answered(&quick).await, "they were given up");
    assert!(answered(&[quick.clone(), vec![0; 4096 - quick.len()]].concat()).await, "the longest");
    assert!(!answered(&[quick.clone(), vec![0; 4097 - quick.len()]].concat()).await, "longer");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Certificates through the mux: Pebble asks the mux's DNS for each app's challenge, and
/// the mux sends each question to the app whose zone it's in.
#[tokio::test(flavor = "multi_thread")]
async fn each_app_gets_its_certificate_through_the_mux() {
    let dir = test_dir("pebble");
    std::fs::write(dir.join("secret"), "a test secret, long enough to sign with").unwrap();
    let config = mux_config(&dir);
    std::fs::create_dir_all(&config.routes_dir).unwrap();
    let (listeners, mux_at) = bind(&config);
    let Some(pebble) = haplak_tls::testing::Pebble::start(&dir.join("pebble"), mux_at.dns_udp).unwrap() else {
        eprintln!("skipped: no Pebble (set PEBBLE, or put it at tools/bin/pebble)");
        return;
    };
    let tls = |zone: &str| {
        let mut t = serde_json::to_value(pebble.tls_config(&[zone])).unwrap();
        t["node_name"] = json!(false);
        t
    };
    let shop_config = config_for(&dir, "shop", "shop.test", tls("shop.test"));
    let blog_config = config_for(&dir, "blog", "blog.test", tls("blog.test"));
    install_route(&config.routes_dir, &shop_config);
    install_route(&config.routes_dir, &blog_config);
    let mux = Mux::new(config).unwrap();
    tokio::spawn(haplak_mux::serve(mux, listeners));
    let shop = start("shop", shop_config).await;
    let blog = start("blog", blog_config).await;

    let roots = pebble.roots().unwrap();
    for (name, says) in [("shop.test", "shop"), ("blog.test", "blog")] {
        let deadline = Instant::now() + Duration::from_secs(90);
        loop {
            let roots = roots.clone();
            let reply = tokio::task::spawn_blocking(move || haplak_tls::testing::tls_exchange(mux_at.https, name, &roots, &get_for(name, "/"))).await.unwrap();
            if let Ok((_, reply)) = reply {
                let reply = String::from_utf8_lossy(&reply).into_owned();
                assert!(reply.ends_with(says), "{name}: {reply}");
                break;
            }
            assert!(Instant::now() < deadline, "{name} has no certificate from Pebble yet: see {}", dir.join("pebble").display());
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }
    shop.stop().await.unwrap();
    blog.stop().await.unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

fn config_for(dir: &Path, name: &str, zone: &str, tls: Value) -> haplak::Config {
    config(dir, name, zone, free_block(), Some(tls))
}
