//! The sockets haplak-mux listens on: passed by systemd (socket activation, so the mux needs
//! no privilege, and new connections queue while it restarts), or bound here.

use crate::config::MuxConfig;
use std::net::SocketAddr;
use std::os::fd::{FromRawFd, RawFd};

/// The first file descriptor systemd passes.
const LISTEN_FDS_START: RawFd = 3;

/// The listening sockets, by what they carry.
#[derive(Default)]
pub struct Listeners {
    pub https: Vec<std::net::TcpListener>,
    pub http: Vec<std::net::TcpListener>,
    pub dns_tcp: Vec<std::net::TcpListener>,
    pub dns_udp: Vec<std::net::UdpSocket>,
    /// The public ports apps claim, each with its socket.
    pub ports: Vec<(u16, std::net::TcpListener)>,
}

impl Listeners {
    /// The sockets systemd passed (`LISTEN_FDS`), told apart by kind and port (the ports of
    /// `listen_https`, `listen_http` and `listen_dns`; any other TCP port is one an app
    /// claims, from `haplak-mux-ports.socket`); else bound at those addresses, and
    /// `listen_ports`.
    pub fn open(config: &MuxConfig) -> Result<Listeners, String> {
        match passed()? {
            Some(sockets) => Listeners::classify(sockets, config),
            None => Listeners::bind(config),
        }
    }

    /// Binds every listener itself (for development and tests). DNS over UDP gets the port
    /// DNS over TCP got (port 0 picks one), as clients try either at the same port.
    pub fn bind(config: &MuxConfig) -> Result<Listeners, String> {
        let tcp = |a: SocketAddr| std::net::TcpListener::bind(a).map_err(|e| format!("listening on {a}: {e}"));
        let udp = |a: SocketAddr| std::net::UdpSocket::bind(a).map_err(|e| format!("listening on {a} (UDP): {e}"));
        let dns_tcp = tcp(config.listen_dns)?;
        let dns_udp = udp(dns_tcp.local_addr().map_err(|e| e.to_string())?)?;
        let ports = config.listen_ports.iter().map(|(p, a)| Ok((*p, tcp(*a)?))).collect::<Result<_, String>>()?;
        Ok(Listeners { https: vec![tcp(config.listen_https)?], http: vec![tcp(config.listen_http)?], dns_tcp: vec![dns_tcp], dns_udp: vec![dns_udp], ports })
    }

    fn classify(sockets: Vec<socket2::Socket>, config: &MuxConfig) -> Result<Listeners, String> {
        let mut out = Listeners::default();
        for s in sockets {
            let addr = s.local_addr().ok().and_then(|a| a.as_socket()).ok_or("systemd passed a socket that isn't an IP one")?;
            let kind = s.r#type().map_err(|e| format!("{addr}: {e}"))?;
            let port = addr.port();
            if kind == socket2::Type::DGRAM && port == config.listen_dns.port() {
                out.dns_udp.push(s.into());
            } else if kind == socket2::Type::STREAM && port == config.listen_https.port() {
                out.https.push(s.into());
            } else if kind == socket2::Type::STREAM && port == config.listen_http.port() {
                out.http.push(s.into());
            } else if kind == socket2::Type::STREAM && port == config.listen_dns.port() {
                out.dns_tcp.push(s.into());
            } else if kind == socket2::Type::STREAM {
                out.ports.push((port, s.into()));
            } else {
                return Err(format!("systemd passed a socket on {addr} ({kind:?}), which isn't for HTTPS, HTTP, DNS or a claimed port"));
            }
        }
        Ok(out)
    }

    /// What it listens on, for the log.
    pub fn describe(&self) -> String {
        let addrs = |what: &str, v: Vec<Option<SocketAddr>>| v.into_iter().flatten().map(|a| format!("{what} {a}")).collect::<Vec<_>>();
        let mut all = addrs("https", self.https.iter().map(|l| l.local_addr().ok()).collect());
        all.extend(addrs("http", self.http.iter().map(|l| l.local_addr().ok()).collect()));
        all.extend(addrs("dns/tcp", self.dns_tcp.iter().map(|l| l.local_addr().ok()).collect()));
        all.extend(addrs("dns/udp", self.dns_udp.iter().map(|l| l.local_addr().ok()).collect()));
        for (port, l) in &self.ports {
            all.extend(addrs(&format!("port {port}"), vec![l.local_addr().ok()]));
        }
        all.join(", ")
    }
}

/// The sockets systemd passed this process, if it did; the variables are then removed, so
/// nothing this process starts takes them for its own.
fn passed() -> Result<Option<Vec<socket2::Socket>>, String> {
    let ours = std::env::var("LISTEN_PID").ok().and_then(|p| p.parse::<u32>().ok()) == Some(std::process::id());
    let count = std::env::var("LISTEN_FDS").ok().and_then(|n| n.parse::<RawFd>().ok());
    // SAFETY: nothing else in the process reads or writes the environment at start-up.
    unsafe {
        std::env::remove_var("LISTEN_PID");
        std::env::remove_var("LISTEN_FDS");
        std::env::remove_var("LISTEN_FDNAMES");
    }
    let (true, Some(count)) = (ours, count) else { return Ok(None) };
    if count == 0 {
        return Ok(None);
    }
    // SAFETY: systemd passes these descriptors to this process to own, from 3 on.
    Ok(Some((LISTEN_FDS_START..LISTEN_FDS_START + count).map(|fd| unsafe { socket2::Socket::from_raw_fd(fd) }).collect()))
}
