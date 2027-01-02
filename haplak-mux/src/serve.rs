//! Serving: each connection or query is routed by the name it's for (or, on a port an app
//! claims whole, by the port), and forwarded to the app node that claims it, on this host,
//! with a PROXY protocol header (all but DNS) so the app sees the client's address. Nothing
//! is decrypted; no certificate or key is held here.

use crate::config::MuxConfig;
use crate::pure::sniff::{self, Sniff};
use crate::pure::table::Table;
use crate::pure::dns;
use crate::listeners::Listeners;
use haplak_config::{Counted, Full, Network, Open, RouteConfig, Seldom, TcpLimits};
use haplak_config::pure::proxy;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::Semaphore;

/// The state file a refused set of routes is described in, under `state_dir`.
pub const REFUSED: &str = "refused";

/// The largest DNS message over UDP, asked or answered: those larger are dropped. Haplak's own
/// DNS answers with 1,232 bytes at most, and resolvers ask for no more than 4,096.
const LARGEST_UDP: usize = 4096;

/// How long after an app refuses a connection it's tried again.
const AGAIN: Duration = Duration::from_millis(50);

/// The running mux: its config and its current table.
pub struct Mux {
    config: MuxConfig,
    table: RwLock<Arc<Table>>,
    /// The connections open now.
    open: Arc<Mutex<Open>>,
    /// A permit for each DNS query over UDP that may be waiting.
    queries: Arc<Semaphore>,
    seldom: Seldom<Reached>,
}

/// A limit that was reached, for the journal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Reached {
    Connections(Full),
    Queries,
}

impl Mux {
    /// The mux for `config`, with the routes now in its `routes_dir`. Refused (so it doesn't
    /// start) if they conflict, or one is a direct-form app's.
    pub fn new(config: MuxConfig) -> Result<Arc<Mux>, String> {
        let table = Table::build(crate::routes::load(&config.routes_dir)?)?;
        let queries = Arc::new(Semaphore::new(config.max_dns_queries.min(Semaphore::MAX_PERMITS)));
        Ok(Arc::new(Mux { config, table: RwLock::new(Arc::new(table)), open: Arc::default(), queries, seldom: Seldom::default() }))
    }

    /// The table now.
    pub fn table(&self) -> Arc<Table> {
        self.table.read().expect("the table").clone()
    }

    /// Reads the routes again (on `SIGHUP`). A set that conflicts is refused as a whole, the
    /// previous set staying in use, and the reason kept in the state file for `status`.
    pub fn reload(&self) -> Result<usize, String> {
        let state = self.config.state_dir.join(REFUSED);
        match crate::routes::load(&self.config.routes_dir).and_then(Table::build) {
            Ok(table) => {
                let n = table.routes().len();
                *self.table.write().expect("the table") = Arc::new(table);
                let _ = std::fs::remove_file(&state);
                Ok(n)
            }
            Err(e) => {
                let _ = std::fs::create_dir_all(&self.config.state_dir);
                let _ = std::fs::write(&state, format!("{e}\n"));
                Err(e)
            }
        }
    }

    /// Counts a connection from `client`, for as long as what this gives lives; `None` if there
    /// are too many.
    fn enter(&self, client: SocketAddr) -> Option<Counted> {
        let limits = TcpLimits { total: self.config.max_connections, per_network: self.config.max_per_network };
        let entered = Counted::enter(&self.open, Network::of(client.ip()), &limits);
        entered.map_err(|full| self.reached(Reached::Connections(full))).ok()
    }

    fn reached(&self, limit: Reached) {
        let c = &self.config;
        self.seldom.tell(limit, || match limit {
            Reached::Connections(Full::InAll) => eprintln!("haplak-mux: closing new connections, as {} are open (max_connections)", c.max_connections),
            Reached::Connections(Full::Network) => eprintln!("haplak-mux: closing new connections from a network that has {} open (max_per_network)", c.max_per_network),
            Reached::Queries => eprintln!("haplak-mux: dropping DNS queries, as {} are waiting for answers (max_dns_queries)", c.max_dns_queries),
        });
    }

    fn idle_timeout(&self) -> Duration {
        Duration::from_millis(self.config.idle_timeout_ms)
    }

    fn sniff_timeout(&self) -> Duration {
        Duration::from_millis(self.config.sniff_timeout_ms)
    }

    /// Connects to an app, or a fallback, at `to`.
    async fn connect(&self, to: SocketAddr) -> std::io::Result<TcpStream> {
        tokio::time::timeout(self.sniff_timeout(), TcpStream::connect(to)).await.map_err(|_| std::io::Error::other("timed out"))?
    }

    /// The same, for a visitor, who sees an error if it fails: an app that refuses may only be
    /// restarting, so it's tried again for a while.
    async fn connect_patiently(&self, to: SocketAddr) -> std::io::Result<TcpStream> {
        let until = tokio::time::Instant::now() + Duration::from_millis(self.config.restart_wait_ms);
        loop {
            match self.connect(to).await {
                Err(e) if e.kind() == std::io::ErrorKind::ConnectionRefused && tokio::time::Instant::now() < until => tokio::time::sleep(AGAIN).await,
                tried => return tried,
            }
        }
    }
}

/// What to say at the start if this process may not open as many files as `max_connections`
/// needs: two for each, one for each DNS query, and some to spare.
pub(crate) fn too_few_files(config: &MuxConfig) -> Option<String> {
    let limits = std::fs::read_to_string("/proc/self/limits").ok()?;
    let line = limits.lines().find_map(|l| l.strip_prefix("Max open files"))?;
    let may: usize = line.split_whitespace().next()?.parse().ok()?;
    let needs = config.max_connections.saturating_mul(2).saturating_add(config.max_dns_queries).saturating_add(100);
    (may < needs).then(|| format!("this process may open {may} files, and max_connections ({}) needs {needs}: raise its limit (LimitNOFILE in its service), or lower max_connections", config.max_connections))
}

/// Serves on `listeners` until SIGTERM or Ctrl-C, reloading the routes on SIGHUP.
pub async fn serve(mux: Arc<Mux>, listeners: Listeners) -> Result<(), String> {
    let tcp = |l: std::net::TcpListener| -> Result<TcpListener, String> {
        l.set_nonblocking(true).map_err(|e| e.to_string())?;
        TcpListener::from_std(l).map_err(|e| e.to_string())
    };
    for l in listeners.https {
        tokio::spawn(accept(mux.clone(), tcp(l)?, Kind::Https));
    }
    for l in listeners.http {
        tokio::spawn(accept(mux.clone(), tcp(l)?, Kind::Http));
    }
    for l in listeners.dns_tcp {
        tokio::spawn(accept(mux.clone(), tcp(l)?, Kind::DnsTcp));
    }
    for (port, l) in listeners.ports {
        tokio::spawn(accept(mux.clone(), tcp(l)?, Kind::Port(port)));
    }
    for s in listeners.dns_udp {
        s.set_nonblocking(true).map_err(|e| e.to_string())?;
        tokio::spawn(dns_udp(mux.clone(), Arc::new(UdpSocket::from_std(s).map_err(|e| e.to_string())?)));
    }
    use tokio::signal::unix::{SignalKind, signal};
    let mut hup = signal(SignalKind::hangup()).map_err(|e| e.to_string())?;
    let mut term = signal(SignalKind::terminate()).map_err(|e| e.to_string())?;
    loop {
        tokio::select! {
            _ = hup.recv() => match mux.reload() {
                Ok(n) => eprintln!("haplak-mux: reloaded {n} route(s)"),
                Err(e) => eprintln!("haplak-mux: refused the new routes, keeping the previous ones: {e}"),
            },
            _ = term.recv() => return Ok(()),
            _ = tokio::signal::ctrl_c() => return Ok(()),
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Kind {
    Https,
    Http,
    DnsTcp,
    /// A public port an app claims whole.
    Port(u16),
}

async fn accept(mux: Arc<Mux>, listener: TcpListener, kind: Kind) {
    loop {
        let Ok((stream, client)) = listener.accept().await else {
            tokio::time::sleep(Duration::from_millis(50)).await;
            continue;
        };
        let Some(counted) = mux.enter(client) else { continue };
        let mux = mux.clone();
        tokio::spawn(async move {
            let _counted = counted;
            let _ = match kind {
                Kind::Https => https(&mux, stream, client).await,
                Kind::Http => http(&mux, stream, client).await,
                Kind::DnsTcp => dns_tcp(&mux, stream).await,
                Kind::Port(port) => claimed(&mux, stream, client, port).await,
            };
        });
    }
}

/// Reads from `stream` until `sniffer` is done, `max` bytes are read, or the time is up;
/// the bytes read, and the name. `None` if the client went away or was too slow.
async fn sniff(stream: &mut TcpStream, max: usize, timeout: Duration, sniffer: fn(&[u8]) -> Sniff) -> Option<(Vec<u8>, Option<String>)> {
    let mut buf = Vec::with_capacity(1024);
    let reading = async {
        let mut chunk = [0u8; 4096];
        loop {
            match sniffer(&buf) {
                Sniff::Done(name) => return Some(name),
                Sniff::More if buf.len() >= max => return Some(None),
                Sniff::More => {}
            }
            let n = stream.read(&mut chunk).await.ok()?;
            if n == 0 {
                return None;
            }
            buf.extend_from_slice(&chunk[..n]);
        }
    };
    let name = tokio::time::timeout(timeout, reading).await.ok()??;
    Some((buf, name))
}

/// An address as the app should see it: an IPv4 client reaching a listener on `[::]` is
/// IPv4, not `::ffff:` mapped.
fn canonical(a: SocketAddr) -> SocketAddr {
    SocketAddr::new(a.ip().to_canonical(), a.port())
}

/// Where a connection goes: the address, and whether a PROXY header goes first.
fn target(route: Option<&RouteConfig>, of_route: fn(&RouteConfig) -> Option<SocketAddr>, fallback: Option<SocketAddr>, fallback_proxy: bool) -> Option<(SocketAddr, bool)> {
    match route {
        // A name an app claims goes to it, or nowhere (without HTTPS, say): never elsewhere.
        Some(r) => of_route(r).map(|a| (a, true)),
        None => fallback.map(|a| (a, fallback_proxy)),
    }
}

/// Port 443: routed by the ClientHello's server name.
async fn https(mux: &Mux, mut stream: TcpStream, client: SocketAddr) -> std::io::Result<()> {
    let Some((read, name)) = sniff(&mut stream, sniff::MAX_HELLO, mux.sniff_timeout(), sniff::sni).await else { return Ok(()) };
    let table = mux.table();
    let route = name.as_deref().and_then(|n| table.lookup(n));
    let Some((to, proxy)) = target(route, |r| r.https, mux.config.fallback.https, mux.config.fallback_proxy_protocol) else { return Ok(()) };
    forward(mux, stream, client, read, to, proxy).await
}

/// Port 80: routed by the first request's `Host` (browsers don't mix hosts on a connection).
async fn http(mux: &Mux, mut stream: TcpStream, client: SocketAddr) -> std::io::Result<()> {
    let Some((read, name)) = sniff(&mut stream, sniff::MAX_HEAD, mux.sniff_timeout(), sniff::host).await else { return Ok(()) };
    let table = mux.table();
    let route = name.as_deref().and_then(|n| table.lookup(n));
    match target(route, |r| Some(r.http), mux.config.fallback.http, mux.config.fallback_proxy_protocol) {
        Some((to, proxy)) => forward(mux, stream, client, read, to, proxy).await,
        None => {
            let body = "No site here has that name.\n";
            let reply = format!("HTTP/1.1 421 Misdirected Request\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            stream.write_all(reply.as_bytes()).await?;
            stream.shutdown().await
        }
    }
}

/// A port an app claims whole (SMTP's 25, which has no name to route by until after
/// STARTTLS): forwarded to it at once, with a PROXY header. Closed if no app claims it now.
async fn claimed(mux: &Mux, stream: TcpStream, client: SocketAddr, port: u16) -> std::io::Result<()> {
    let table = mux.table();
    let Some((_, to)) = table.port(port) else { return Ok(()) };
    forward(mux, stream, client, Vec::new(), to, true).await
}

/// Connects to `to`, sends the PROXY header (if `proxy`) and what was read, then copies both
/// ways until both sides close, or neither says anything for a long time.
async fn forward(mux: &Mux, mut stream: TcpStream, client: SocketAddr, read: Vec<u8>, to: SocketAddr, proxy: bool) -> std::io::Result<()> {
    let mut upstream = mux.connect_patiently(to).await?;
    upstream.set_nodelay(true)?;
    stream.set_nodelay(true)?;
    let mut first = if proxy { proxy::encode(canonical(client), canonical(stream.local_addr()?)) } else { Vec::new() };
    first.extend_from_slice(&read);
    upstream.write_all(&first).await?;
    crate::idle::copy(&mut stream, &mut upstream, mux.idle_timeout()).await
}

/// DNS over TCP: the first length-prefixed message is routed by its question, then the
/// connection forwarded whole. No PROXY header: an app's DNS answers don't depend on the
/// client. An app that can't be reached isn't waited for, as another node can answer.
async fn dns_tcp(mux: &Mux, mut stream: TcpStream) -> std::io::Result<()> {
    let first = async {
        let len = stream.read_u16().await? as usize;
        let mut msg = vec![0u8; len];
        stream.read_exact(&mut msg).await?;
        Ok::<_, std::io::Error>(msg)
    };
    let msg = tokio::time::timeout(mux.sniff_timeout(), first).await.map_err(|_| std::io::Error::other("timed out"))??;
    let table = mux.table();
    let route = dns::question(&msg).and_then(|n| table.lookup(&n).cloned());
    let mut framed = (msg.len() as u16).to_be_bytes().to_vec();
    let answer = match target(route.as_ref(), |r| r.dns, mux.config.fallback.dns, false) {
        Some((to, _)) => match mux.connect(to).await {
            Ok(mut upstream) => {
                framed.extend_from_slice(&msg);
                upstream.write_all(&framed).await?;
                return crate::idle::copy(&mut stream, &mut upstream, mux.idle_timeout()).await;
            }
            Err(_) => dns::failed(&msg),
        },
        None => dns::refused(&msg),
    };
    if let Some(answer) = answer {
        let mut out = (answer.len() as u16).to_be_bytes().to_vec();
        out.extend_from_slice(&answer);
        stream.write_all(&out).await?;
    }
    Ok(())
}

/// DNS over UDP: each query is routed by its question, sent to the app's DNS from a fresh
/// socket, and the answer relayed back. If the app gives none (it's stopped, say), the answer is
/// `SERVFAIL`: silence would leave whoever asked waiting before they try another node.
async fn dns_udp(mux: Arc<Mux>, socket: Arc<UdpSocket>) {
    // One byte over, to tell a message too long from the longest.
    let mut buf = vec![0u8; LARGEST_UDP + 1];
    loop {
        let Ok((n, client)) = socket.recv_from(&mut buf).await else { continue };
        if n > LARGEST_UDP {
            continue;
        }
        let Ok(permit) = mux.queries.clone().try_acquire_owned() else {
            mux.reached(Reached::Queries);
            continue;
        };
        let query = buf[..n].to_vec();
        let (mux, socket) = (mux.clone(), socket.clone());
        tokio::spawn(async move {
            let _permit = permit;
            let table = mux.table();
            let route = dns::question(&query).and_then(|name| table.lookup(&name).cloned());
            let answer = match target(route.as_ref(), |r| r.dns, mux.config.fallback.dns, false) {
                Some((to, _)) => ask(&query, to, Duration::from_millis(mux.config.dns_timeout_ms)).await.or_else(|| dns::failed(&query)),
                None => dns::refused(&query),
            };
            if let Some(answer) = answer {
                let _ = socket.send_to(&answer, client).await;
            }
        });
    }
}

/// Sends `query` to the DNS server at `to`; its answer, if it gives one in time.
async fn ask(query: &[u8], to: SocketAddr, timeout: Duration) -> Option<Vec<u8>> {
    let local: SocketAddr = if to.is_ipv4() { "0.0.0.0:0".parse().ok()? } else { "[::]:0".parse().ok()? };
    let s = UdpSocket::bind(local).await.ok()?;
    s.connect(to).await.ok()?;
    s.send(query).await.ok()?;
    let mut buf = vec![0u8; LARGEST_UDP + 1];
    let n = tokio::time::timeout(timeout, s.recv(&mut buf)).await.ok()?.ok()?;
    buf.truncate(n);
    (n <= LARGEST_UDP).then_some(buf)
}

/// For `status`: whether the node behind `route` answers its `/up` (with a PROXY `LOCAL`
/// header, as the node expects one): its status code, or why not.
pub fn up(route: &RouteConfig) -> Result<u16, String> {
    use std::io::{Read, Write};
    let mut s = std::net::TcpStream::connect_timeout(&route.http, Duration::from_secs(2)).map_err(|e| e.to_string())?;
    s.set_read_timeout(Some(Duration::from_secs(5))).map_err(|e| e.to_string())?;
    let mut req = if route.form == haplak_config::Form::Mux { proxy::encode_local() } else { Vec::new() };
    req.extend_from_slice(format!("GET /up HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n", route.zone).as_bytes());
    s.write_all(&req).map_err(|e| e.to_string())?;
    let mut reply = String::new();
    let _ = s.read_to_string(&mut reply);
    reply.split(' ').nth(1).and_then(|c| c.parse().ok()).ok_or_else(|| "not an HTTP answer".to_string())
}

/// The last refused set of routes, if the running mux kept one.
pub fn refused(state_dir: &std::path::Path) -> Option<String> {
    std::fs::read_to_string(state_dir.join(REFUSED)).ok().map(|s| s.trim().to_string())
}

/// Where the host's firewall rules are kept, once applied: there, they say the firewall is on.
pub fn firewall_path(config_path: &std::path::Path) -> PathBuf {
    config_path.parent().unwrap_or(std::path::Path::new("/etc/haplak/haplak-mux")).join("firewall.ufw")
}
