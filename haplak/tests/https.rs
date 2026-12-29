//! A node serving HTTPS (with a certificate it already holds, so no ACME server is
//! needed), its plain address sending visitors there, and the security headers on both.

use haplak::axum::Router;
use haplak::axum::routing::get;
use haplak::db::Models;
use haplak::testing::http;
use haplak_tls::rustls::RootCertStore;
use std::net::{TcpListener, UdpSocket};

/// A port free for both TCP and UDP, as QuePaxa's peer and DNS ports need.
fn free_port() -> u16 {
    loop {
        let tcp = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = tcp.local_addr().unwrap().port();
        if UdpSocket::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_node_serves_https_and_sends_plain_http_there() {
    serves(false).await;
}

/// Behind haplak-mux: the PROXY header comes before the TLS handshake, and the plain
/// address sends visitors to HTTPS on 443, where the mux takes it, not the node's own port.
#[tokio::test(flavor = "multi_thread")]
async fn behind_the_mux_the_header_comes_first() {
    serves(true).await;
}

async fn serves(proxy: bool) {
    let dir = std::env::temp_dir().join(format!("haplak-https-{proxy}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    // The certificate the node holds, as if from an earlier order. Its ACME server can't be
    // reached, so the node never orders another (asking for renewal information just
    // fails), and the test needs no network.
    let directory = "https://127.0.0.1:1/directory";
    let state = dir.join("tls");
    std::fs::create_dir_all(&state).unwrap();
    let cert = rcgen::generate_simple_self_signed(vec!["shop.test".to_string()]).unwrap();
    std::fs::write(state.join("privkey.pem"), cert.signing_key.serialize_pem()).unwrap();
    std::fs::write(state.join("fullchain.pem"), cert.cert.pem()).unwrap();
    std::fs::write(state.join("directory"), format!("{directory}\n")).unwrap();
    std::fs::write(dir.join("secret"), "a test secret, long enough to sign with").unwrap();

    let config: haplak::Config = serde_json::from_value(serde_json::json!({
        "node": {
            "secret": haplak_consensus::TEST_SECRET,
            "id": 0, "quiet": true, "data_dir": dir.join("n0"),
            "peers": [{"id": 0, "addr": format!("127.0.0.1:{}", free_port())}],
            "dns": {"zone": "shop.test", "listen": [format!("127.0.0.1:{}", free_port())]},
        },
        "db": {"path": dir.join("n0.redb")},
        "http": "127.0.0.1:0",
        "https": "127.0.0.1:0",
        "secret_file": dir.join("secret"),
        "tls": {"agree_tos": true, "names": ["shop.test"], "node_name": false, "directory": directory, "state_dir": state},
        "proxy_protocol": proxy,
    }))
    .unwrap();
    let hello = |_: &haplak::Context| Ok(Router::new().route("/", get(|| async { "hello" })));
    let node = haplak::App::new(Models::new()).start(config, hello).await.unwrap();
    let https = node.https.expect("serving HTTPS");
    assert_eq!(node.url(), format!("https://{https}"));

    // Over HTTPS: the page, with the security headers, HSTS among them.
    let mut roots = RootCertStore::empty();
    roots.add(cert.cert.der().clone()).unwrap();
    let request = b"GET / HTTP/1.1\r\nHost: shop.test\r\nConnection: close\r\n\r\n";
    let header = if proxy { haplak_config::pure::proxy::encode("203.0.113.9:4444".parse().unwrap(), https) } else { Vec::new() };
    let (_, reply) = tokio::task::spawn_blocking(move || haplak_tls::testing::tls_exchange_after(https, &header, "shop.test", &roots, request)).await.unwrap().unwrap();
    let reply = String::from_utf8_lossy(&reply).to_lowercase();
    assert!(reply.starts_with("http/1.1 200"), "{reply}");
    assert!(reply.ends_with("hello"), "{reply}");
    assert!(reply.contains("content-security-policy: default-src 'self'; script-src 'self';"), "{reply}");
    assert!(reply.contains("strict-transport-security: max-age=31536000"), "{reply}");

    // Over plain HTTP: sent to the same address over HTTPS, but for `/up`.
    if proxy {
        let local = haplak_config::pure::proxy::encode_local();
        let reply = raw(node.addr, &local, "/products?shown=8").await;
        assert!(reply.starts_with("HTTP/1.1 308"), "{reply}");
        assert!(reply.contains("location: https://shop.test/products?shown=8\r\n"), "443, so no port: {reply}");
        assert!(raw(node.addr, b"", "/up").await.is_empty(), "no header, no answer");
    } else {
        let plain = http(node.addr, "GET", "/products?shown=8", None, &[]).await.unwrap();
        assert_eq!(plain.status, 308);
        let to = format!("https://127.0.0.1:{}/products?shown=8", https.port());
        assert_eq!(plain.location(), Some(to.as_str()));
        assert!(plain.header("strict-transport-security").is_none(), "not over plain HTTP");
        let up = http(node.addr, "GET", "/up", None, &[]).await.unwrap();
        assert!(up.status == 200 || up.status == 503, "{}", up.status);
    }

    node.stop().await.unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

/// Sends `prefix`, then a GET of `path` for `shop.test`; everything sent back.
async fn raw(addr: std::net::SocketAddr, prefix: &[u8], path: &str) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
    s.write_all(prefix).await.unwrap();
    s.write_all(format!("GET {path} HTTP/1.1\r\nHost: shop.test\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
    let mut out = Vec::new();
    let _ = tokio::time::timeout(std::time::Duration::from_secs(10), s.read_to_end(&mut out)).await;
    String::from_utf8_lossy(&out).into_owned()
}
