//! DNS over UDP and over TCP (RFC 7766), answering from a [`Zone`] with a
//! [`View`] taken afresh for every query.
//!
//! Each listening address has a UDP thread and a TCP accept thread; each TCP
//! connection gets a thread of its own (at most [`MAX_TCP`] at once), which
//! answers any number of queries and closes after [`TCP_IDLE`] without one.

use crate::core::dns::wire::Name;
use crate::core::dns::zone::{Transport, View, Zone};
use crate::poll::{self, PollFd, POLLIN};
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::os::fd::AsRawFd;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

/// TCP connections served at once; further ones are closed at once.
pub const MAX_TCP: usize = 64;
/// A TCP connection with no query for this long is closed.
pub const TCP_IDLE: Duration = Duration::from_secs(10);
/// How often the listening threads check whether to stop.
const STOP_CHECK: Duration = Duration::from_millis(200);

type ViewFn = dyn Fn() -> View + Send + Sync;

/// Sockets bound but not yet served, so that a failure to bind (port 53
/// needs privilege) is found before anything else starts.
pub struct Bound {
    sockets: Vec<(UdpSocket, TcpListener)>,
}

/// Binds UDP and TCP on every address in `listen`.
pub fn bind(listen: &[SocketAddr]) -> io::Result<Bound> {
    let mut sockets = Vec::new();
    for addr in listen {
        let err = |e: io::Error| io::Error::new(e.kind(), format!("dns: binding {addr}: {e}"));
        let udp = UdpSocket::bind(addr).map_err(err)?;
        let tcp = TcpListener::bind(udp.local_addr()?).map_err(err)?;
        sockets.push((udp, tcp));
    }
    Ok(Bound { sockets })
}

impl Bound {
    pub fn addrs(&self) -> Vec<SocketAddr> {
        self.sockets.iter().filter_map(|(u, _)| u.local_addr().ok()).collect()
    }

    /// Starts answering.  `view` is called once per query.
    pub fn serve(self, zone: Zone, view: impl Fn() -> View + Send + Sync + 'static) -> io::Result<DnsServer> {
        let addrs = self.addrs();
        let apex = zone.apex().clone();
        let zone = Arc::new(zone);
        let view: Arc<ViewFn> = Arc::new(view);
        let stop = Arc::new(AtomicBool::new(false));
        let active = Arc::new(AtomicUsize::new(0));
        let mut threads = Vec::new();
        for (udp, tcp) in self.sockets {
            udp.set_read_timeout(Some(STOP_CHECK))?;
            tcp.set_nonblocking(true)?;
            let (z, v, s) = (zone.clone(), view.clone(), stop.clone());
            threads.push(std::thread::spawn(move || udp_loop(udp, &z, &*v, &s)));
            let (z, v, s, a) = (zone.clone(), view.clone(), stop.clone(), active.clone());
            threads.push(std::thread::spawn(move || tcp_loop(tcp, z, v, &s, a)));
        }
        Ok(DnsServer { stop, threads, addrs, apex })
    }
}

/// A running DNS server.
pub struct DnsServer {
    stop: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
    addrs: Vec<SocketAddr>,
    apex: Name,
}

impl DnsServer {
    /// The zone served.
    pub fn apex(&self) -> &Name {
        &self.apex
    }

    pub fn addrs(&self) -> &[SocketAddr] {
        &self.addrs
    }

    /// Stops listening and waits for the listening threads.  Open TCP
    /// connections finish on their own, within [`TCP_IDLE`].
    pub fn shutdown(self) {
        self.stop.store(true, Ordering::SeqCst);
        for t in self.threads {
            let _ = t.join();
        }
    }
}

fn udp_loop(udp: UdpSocket, zone: &Zone, view: &ViewFn, stop: &AtomicBool) {
    let mut buf = vec![0u8; 65536];
    while !stop.load(Ordering::SeqCst) {
        match udp.recv_from(&mut buf) {
            Ok((n, src)) => {
                if let Some(reply) = zone.respond(&buf[..n], &view(), Transport::Udp) {
                    let _ = udp.send_to(&reply, src);
                }
            }
            Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::Interrupted) => {}
            // ICMP errors from earlier sends and the like: keep serving.
            Err(_) => {}
        }
    }
}

fn tcp_loop(listener: TcpListener, zone: Arc<Zone>, view: Arc<ViewFn>, stop: &AtomicBool, active: Arc<AtomicUsize>) {
    while !stop.load(Ordering::SeqCst) {
        let mut fds = [PollFd::new(listener.as_raw_fd(), POLLIN)];
        if poll::wait(&mut fds, STOP_CHECK.as_millis() as i32).unwrap_or(0) == 0 {
            continue;
        }
        while let Ok((stream, _)) = listener.accept() {
            if active.fetch_add(1, Ordering::SeqCst) >= MAX_TCP {
                active.fetch_sub(1, Ordering::SeqCst);
                continue; // dropped: closed
            }
            let (z, v, a) = (zone.clone(), view.clone(), active.clone());
            std::thread::spawn(move || {
                let _ = tcp_conn(stream, &z, &*v);
                a.fetch_sub(1, Ordering::SeqCst);
            });
        }
    }
}

/// Answers queries on one connection, each framed by a two-byte length.
fn tcp_conn(mut s: TcpStream, zone: &Zone, view: &ViewFn) -> io::Result<()> {
    s.set_nonblocking(false)?;
    s.set_read_timeout(Some(TCP_IDLE))?;
    s.set_write_timeout(Some(TCP_IDLE))?;
    s.set_nodelay(true)?;
    loop {
        let mut len = [0u8; 2];
        s.read_exact(&mut len)?;
        let mut query = vec![0u8; u16::from_be_bytes(len) as usize];
        s.read_exact(&mut query)?;
        let Some(reply) = zone.respond(&query, &view(), Transport::Tcp) else { return Ok(()) };
        let mut framed = Vec::with_capacity(2 + reply.len());
        framed.extend_from_slice(&(reply.len() as u16).to_be_bytes());
        framed.extend_from_slice(&reply);
        s.write_all(&framed)?;
    }
}
