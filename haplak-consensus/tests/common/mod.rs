//! Helpers shared by the integration tests.

use std::net::{TcpListener, UdpSocket};
use std::time::{Duration, Instant};

/// `n` different ports, each free for both UDP and TCP on 127.0.0.1 right
/// now, so that parallel test runs, or anything else on the machine, cannot
/// collide with a fixed choice.
pub fn free_ports(n: usize) -> Vec<u16> {
    let mut held = Vec::new();
    while held.len() < n {
        let udp = UdpSocket::bind("127.0.0.1:0").unwrap();
        let port = udp.local_addr().unwrap().port();
        if let Ok(tcp) = TcpListener::bind(("127.0.0.1", port)) {
            held.push((udp, tcp, port));
        }
    }
    held.into_iter().map(|(_, _, p)| p).collect()
}

/// Waits up to `secs` seconds for `cond`, polling.
pub fn eventually(secs: u64, what: &str, mut cond: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(secs);
    while !cond() {
        assert!(Instant::now() < deadline, "timed out waiting until {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}
