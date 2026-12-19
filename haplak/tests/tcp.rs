//! A protocol of the app's own, beside its pages.

use haplak::TcpLimits;
use haplak::axum::Router;
use haplak::db::Models;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

type Bound = Arc<Mutex<Option<SocketAddr>>>;

/// Says where the client is, then repeats what it says until it stops, or the app does.
fn router(ctx: &haplak::Context, bound: &Bound) -> Result<Router, String> {
    let stopping = ctx.clone();
    let addr = ctx.serve_tcp("127.0.0.1:0".parse().unwrap(), TcpLimits { total: 10, per_network: 2 }, move |mut s, client| {
        let ctx = stopping.clone();
        async move {
            let _ = s.write_all(format!("{}\n", client.ip()).as_bytes()).await;
            let mut buf = [0u8; 64];
            loop {
                tokio::select! {
                    _ = ctx.stopped() => { let _ = s.write_all(b"bye\n").await; return }
                    n = s.read(&mut buf) => match n {
                        Ok(n) if n > 0 => { let _ = s.write_all(&buf[..n]).await; }
                        _ => return,
                    }
                }
            }
        }
    })?;
    *bound.lock().unwrap() = Some(addr);
    Ok(Router::new())
}

async fn line(s: &mut TcpStream) -> String {
    let mut out = Vec::new();
    while let Ok(b) = s.read_u8().await {
        if b == b'\n' {
            break;
        }
        out.push(b);
    }
    String::from_utf8(out).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn an_app_serves_its_own_protocol_within_limits_and_stops_cleanly() {
    let bound = Bound::default();
    let b = bound.clone();
    let cluster = haplak::testing::cluster("tcp", 1, || haplak::App::new(Models::new()), move |ctx: &haplak::Context| router(ctx, &b)).await;
    let addr = bound.lock().unwrap().unwrap();
    let mut one = TcpStream::connect(addr).await.unwrap();
    assert_eq!(line(&mut one).await, "127.0.0.1");
    one.write_all(b"hello\n").await.unwrap();
    assert_eq!(line(&mut one).await, "hello");
    let mut two = TcpStream::connect(addr).await.unwrap();
    assert_eq!(line(&mut two).await, "127.0.0.1");
    let mut three = TcpStream::connect(addr).await.unwrap();
    assert_eq!(line(&mut three).await, "", "a third from one address is closed");
    drop(two);
    // Its place is free once the node has seen it go.
    let mut again = String::new();
    for _ in 0..50 {
        let mut s = TcpStream::connect(addr).await.unwrap();
        again = line(&mut s).await;
        if !again.is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(again, "127.0.0.1");
    let stopping = tokio::spawn(cluster.stop());
    assert_eq!(line(&mut one).await, "bye", "the handler hears of it");
    stopping.await.unwrap();
    assert!(TcpStream::connect(addr).await.is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn background_work_ends_with_the_app_or_is_dropped() {
    use std::sync::atomic::{AtomicU32, Ordering};
    // How many times each has looked; and whether the first finished its work.
    let (looks, stubborn, finished) = (Arc::new(AtomicU32::new(0)), Arc::new(AtomicU32::new(0)), Arc::new(AtomicU32::new(0)));
    let (l, s, f) = (looks.clone(), stubborn.clone(), finished.clone());
    let cluster = haplak::testing::cluster("background", 1, || haplak::App::new(Models::new()), move |ctx: &haplak::Context| {
        let (background, l, f) = (ctx.clone(), l.clone(), f.clone());
        ctx.run(async move {
            loop {
                tokio::select! {
                    _ = background.stopped() => {
                        assert!(background.is_stopping());
                        f.store(1, Ordering::SeqCst);
                        return;
                    }
                    _ = tokio::time::sleep(std::time::Duration::from_millis(10)) => { l.fetch_add(1, Ordering::SeqCst); }
                }
            }
        });
        // One that never listens.
        let s = s.clone();
        ctx.run(async move {
            loop {
                s.fetch_add(1, Ordering::SeqCst);
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        });
        assert!(!ctx.is_stopping());
        Ok(Router::new())
    })
    .await;
    while looks.load(Ordering::SeqCst) < 3 || stubborn.load(Ordering::SeqCst) < 3 {
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let began = std::time::Instant::now();
    cluster.stop().await;
    let took = began.elapsed();
    assert_eq!(finished.load(Ordering::SeqCst), 1, "the one that listens finishes");
    assert!(took >= haplak::STOP_GRACE && took < haplak::STOP_GRACE * 2, "the other is waited for, then dropped: {took:?}");
    let after = stubborn.load(Ordering::SeqCst);
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert_eq!(stubborn.load(Ordering::SeqCst), after, "and is gone");
}
