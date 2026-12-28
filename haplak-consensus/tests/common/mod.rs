//! Helpers shared by the integration tests.

use std::net::{TcpListener, UdpSocket};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// The ports the tests choose from. They are below those the system hands out by itself (from
/// 32768 on Linux, 49152 on macOS), to outgoing connections and to sockets bound to port 0: one
/// of those could otherwise take a port between `free_ports` finding it and its node binding it.
const PORTS: std::ops::Range<u32> = 10_000..32_768;

/// `n` different ports, each free for both UDP and TCP on 127.0.0.1 right now. No two calls in
/// one test program give the same port, and each program starts at a different place, so that
/// parallel runs, or anything else on the machine, are unlikely to collide.
pub fn free_ports(n: usize) -> Vec<u16> {
    static START: OnceLock<u32> = OnceLock::new();
    static TRIED: AtomicU32 = AtomicU32::new(0);
    let start = *START.get_or_init(|| {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.subsec_nanos());
        nanos.wrapping_add(std::process::id().wrapping_mul(7919)) % PORTS.len() as u32
    });
    let mut free = Vec::new();
    while free.len() < n {
        let tried = TRIED.fetch_add(1, Ordering::Relaxed);
        assert!(tried < PORTS.len() as u32, "no free ports left in {PORTS:?}");
        let port = (PORTS.start + (start + tried) % PORTS.len() as u32) as u16;
        if UdpSocket::bind(("127.0.0.1", port)).is_ok() && TcpListener::bind(("127.0.0.1", port)).is_ok() {
            free.push(port);
        }
    }
    free
}

/// Waits up to `secs` seconds for `cond`, polling.
pub fn eventually(secs: u64, what: &str, mut cond: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(secs);
    while !cond() {
        assert!(Instant::now() < deadline, "timed out waiting until {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}
