//! HTTPS requests, to the ACME server and for an app's own use: one connection per request,
//! checked against the Mozilla roots (and any extra roots configured, for a test server).

use crate::core::http::{self, Response, Url, MAX_RESPONSE};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName};
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long to wait to connect, and for each read or write.
const TIMEOUT: Duration = Duration::from_secs(20);
/// How long a whole response may take, however steadily it comes.
const WHOLE: Duration = Duration::from_secs(120);

pub struct Https {
    config: Arc<ClientConfig>,
    /// Whether the last request that worked went over IPv4 (`Some(true)`) or IPv6: that kind
    /// of address is tried first next time, so a host whose IPv6 goes nowhere waits it out
    /// once, not on every request.
    worked: Mutex<Option<bool>>,
}

impl Https {
    /// A client trusting the Mozilla roots, and those in `extra_roots` (PEM).
    pub fn new(extra_roots: Option<&Path>) -> io::Result<Https> {
        let mut roots = RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
        if let Some(path) = extra_roots {
            let certs = CertificateDer::pem_file_iter(path)
                .and_then(|i| i.collect::<Result<Vec<_>, _>>())
                .map_err(|e| io::Error::other(format!("reading {}: {e}", path.display())))?;
            if certs.is_empty() {
                return Err(io::Error::other(format!("{}: no certificates", path.display())));
            }
            for c in certs {
                roots.add(c).map_err(|e| io::Error::other(format!("{}: {e}", path.display())))?;
            }
        }
        let config = ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()
            .map_err(io::Error::other)?
            .with_root_certificates(roots)
            .with_no_client_auth();
        Ok(Https { config: Arc::new(config), worked: Mutex::new(None) })
    }

    /// Makes one request and reads the whole response, trying each of the server's addresses
    /// in turn until one gives a response: a host's IPv6 may connect and then carry nothing
    /// (full-sized packets lost), and IPv4 still work. (Sending a request again is safe here:
    /// each ACME request carries a nonce the server accepts once.)
    pub fn request(&self, method: &str, url: &str, headers: &[(&str, &str)], body: &[u8]) -> io::Result<Response> {
        let u = Url::parse(url).map_err(io::Error::other)?;
        self.request_at((u.host.as_str(), u.port).to_socket_addrs()?.collect(), method, url, headers, body)
    }

    /// As [`request`](Https::request), to a server whose addresses have been looked up
    /// already. (The request may be made to several of them, so it must be safe to repeat.)
    pub fn request_at(&self, mut addrs: Vec<SocketAddr>, method: &str, url: &str, headers: &[(&str, &str)], body: &[u8]) -> io::Result<Response> {
        let u = Url::parse(url).map_err(io::Error::other)?;
        let prefer_v4 = *self.worked.lock().expect("worked lock");
        if let Some(v4) = prefer_v4 {
            addrs.sort_by_key(|a| a.is_ipv4() != v4); // the kind that worked first, in order
        }
        let response = each_address(addrs, &u.host, |addr| self.request_via(addr, &u, method, url, headers, body))?;
        *self.worked.lock().expect("worked lock") = Some(response.1.is_ipv4());
        Ok(response.0)
    }

    /// One request, through `addr`.
    fn request_via(&self, addr: SocketAddr, u: &Url, method: &str, url: &str, headers: &[(&str, &str)], body: &[u8]) -> io::Result<Response> {
        let tcp = TcpStream::connect_timeout(&addr, TIMEOUT)?;
        tcp.set_read_timeout(Some(TIMEOUT))?;
        tcp.set_write_timeout(Some(TIMEOUT))?;
        let name = ServerName::try_from(u.host.clone()).map_err(|e| io::Error::other(format!("{}: {e}", u.host)))?;
        let conn = ClientConnection::new(self.config.clone(), name).map_err(io::Error::other)?;
        let mut tls = StreamOwned::new(conn, tcp);
        tls.write_all(&http::request(method, u, headers, body))?;
        tls.flush()?;
        let mut bytes = Vec::new();
        let mut chunk = [0u8; 16 * 1024];
        let began = Instant::now();
        loop {
            if began.elapsed() > WHOLE {
                return Err(io::Error::new(io::ErrorKind::TimedOut, format!("{url}: the response took too long")));
            }
            match tls.read(&mut chunk) {
                Ok(0) => break,
                Ok(k) => {
                    bytes.extend_from_slice(&chunk[..k]);
                    if bytes.len() > MAX_RESPONSE + 64 * 1024 {
                        return Err(io::Error::other(format!("{url}: response too large")));
                    }
                }
                // Servers that close without close_notify: what arrived is whole
                // if it parses (Content-Length or chunking says so).
                Err(e) if e.kind() == io::ErrorKind::UnexpectedEof && !bytes.is_empty() => break,
                Err(e) => return Err(io::Error::new(e.kind(), format!("{method} {url}: {e}"))),
            }
        }
        http::parse_response(&bytes, method == "HEAD").map_err(|e| io::Error::other(format!("{method} {url}: {e}")))
    }
}

/// Runs `attempt` with each of `addrs` in turn, until one succeeds: its result, and the address
/// it used. Fails with the last error, naming its address, if none does.
fn each_address<T>(addrs: Vec<SocketAddr>, host: &str, mut attempt: impl FnMut(SocketAddr) -> io::Result<T>) -> io::Result<(T, SocketAddr)> {
    let mut last = io::Error::other(format!("{host}: no address"));
    for addr in addrs {
        match attempt(addr) {
            Ok(t) => return Ok((t, addr)),
            Err(e) => last = io::Error::new(e.kind(), format!("{host} ({addr}): {e}")),
        }
    }
    Err(last)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_that_fails_is_passed_over_for_the_next() {
        let (v6, v4): (SocketAddr, SocketAddr) = ("[2001:db8::1]:443".parse().unwrap(), "192.0.2.1:443".parse().unwrap());
        // IPv6 connects, then times out; IPv4 answers.
        let mut tried = Vec::new();
        let (got, via) = each_address(vec![v6, v4], "example", |a| {
            tried.push(a);
            if a.is_ipv6() { Err(io::Error::new(io::ErrorKind::TimedOut, "timed out")) } else { Ok("a response") }
        })
        .unwrap();
        assert_eq!((got, via, tried), ("a response", v4, vec![v6, v4]));
        // None answering: the last one's error, naming it.
        let e = each_address(vec![v6], "example", |_| Err::<(), _>(io::Error::new(io::ErrorKind::HostUnreachable, "unreachable"))).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::HostUnreachable);
        assert!(e.to_string().contains("example ([2001:db8::1]:443): unreachable"), "{e}");
        assert!(each_address(vec![], "example", |_| Ok(())).unwrap_err().to_string().contains("no address"));
    }
}
