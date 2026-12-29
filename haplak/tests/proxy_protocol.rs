//! A node behind haplak-mux (`proxy_protocol`): each connection's PROXY header gives the
//! client's address, which the pages see, and a connection without one is refused. The
//! headers here are made by hand, as the mux would send them.

use haplak::axum::Router;
use haplak::axum::extract::Request;
use haplak::axum::routing::get;
use haplak::db::Models;
use haplak_config::pure::proxy;
use std::net::{SocketAddr, TcpListener, UdpSocket};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

fn free_port() -> u16 {
    loop {
        let tcp = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = tcp.local_addr().unwrap().port();
        if UdpSocket::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
}

/// Sends `prefix`, then a GET of `path`; everything the node sent back.
async fn exchange(addr: SocketAddr, prefix: &[u8], path: &str) -> String {
    let mut s = TcpStream::connect(addr).await.unwrap();
    s.write_all(prefix).await.unwrap();
    s.write_all(format!("GET {path} HTTP/1.1\r\nHost: shop.test\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
    let mut out = Vec::new();
    let _ = tokio::time::timeout(std::time::Duration::from_secs(10), s.read_to_end(&mut out)).await;
    String::from_utf8_lossy(&out).into_owned()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_client_is_the_one_the_header_names() {
    let dir = std::env::temp_dir().join(format!("haplak-proxy-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("secret"), "a test secret, long enough to sign with").unwrap();
    let config: haplak::Config = serde_json::from_value(serde_json::json!({
        "node": {"id": 0, "quiet": true, "secret": haplak_consensus::TEST_SECRET, "data_dir": dir.join("n0"), "peers": [{"id": 0, "addr": format!("127.0.0.1:{}", free_port())}]},
        "db": {"path": dir.join("n0.redb")},
        "http": "127.0.0.1:0",
        "secret_file": dir.join("secret"),
        "proxy_protocol": true,
    }))
    .unwrap();
    let who = |_: &haplak::Context| Ok(Router::new().route("/who", get(|r: Request| async move { haplak::view::client_addr(r.extensions()).map(|a| a.to_string()).unwrap_or_default() })));
    // Where other machines could send a header of their own, it won't start; nor will it with a
    // secret that anyone could guess.
    let refused = async |change: &dyn Fn(&mut haplak::Config)| {
        let mut config = config.clone();
        change(&mut config);
        match haplak::App::new(Models::new()).start(config, who).await {
            Ok(_) => panic!("it started"),
            Err(e) => e.to_string(),
        }
    };
    let e = refused(&|c| c.http = "0.0.0.0:0".parse().unwrap()).await;
    assert!(e.contains("proxy_protocol needs http"), "{e}");
    std::fs::write(dir.join("short"), "secret\n").unwrap();
    let e = refused(&|c| c.secret_file = dir.join("short")).await;
    assert!(e.contains("short: the secret is only 6 bytes long"), "{e}");
    let serves = |ctx: &haplak::Context| {
        let e = ctx.serve_tcp("0.0.0.0:0".parse().unwrap(), haplak::TcpLimits::default(), |_, _| async {}).unwrap_err();
        assert!(e.contains("loopback"), "{e}");
        who(ctx)
    };
    let node = haplak::App::new(Models::new()).start(config.clone(), serves).await.unwrap();
    let addr = node.addr;

    // The address in the header, IPv4 or IPv6, is the client's.
    let reply = exchange(addr, &proxy::encode("203.0.113.9:4444".parse().unwrap(), addr), "/who").await;
    assert!(reply.starts_with("HTTP/1.1 200") && reply.ends_with("203.0.113.9:4444"), "{reply}");
    let reply = exchange(addr, &proxy::encode("[2001:db8::9]:4444".parse().unwrap(), addr), "/who").await;
    assert!(reply.ends_with("[2001:db8::9]:4444"), "{reply}");

    // So a visitor's `/up` has no figures, though the mux reached it over loopback...
    let reply = exchange(addr, &proxy::encode("203.0.113.9:4444".parse().unwrap(), addr), "/up").await;
    assert!(!reply.contains("\"applied\""), "{reply}");
    // ... but a LOCAL header (`status`'s) is this machine's own connection, which has them.
    let reply = exchange(addr, &proxy::encode_local(), "/up").await;
    assert!(reply.contains('{'), "{reply}");

    // Without a header: refused, with nothing sent back.
    assert_eq!(exchange(addr, b"", "/who").await, "");

    node.stop().await.unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}
