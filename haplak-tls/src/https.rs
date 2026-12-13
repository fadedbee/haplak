//! HTTPS requests to the ACME server: one connection per request, checked
//! against the Mozilla roots (and any extra roots configured, for a test
//! server).

use crate::core::http::{self, Response, Url, MAX_RESPONSE};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName};
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};
use std::io::{self, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

/// How long to wait to connect, and for each read or write.
const TIMEOUT: Duration = Duration::from_secs(20);

pub struct Https {
    config: Arc<ClientConfig>,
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
        Ok(Https { config: Arc::new(config) })
    }

    /// Makes one request and reads the whole response.
    pub fn request(&self, method: &str, url: &str, headers: &[(&str, &str)], body: &[u8]) -> io::Result<Response> {
        let u = Url::parse(url).map_err(io::Error::other)?;
        let addr = (u.host.as_str(), u.port)
            .to_socket_addrs()?
            .next()
            .ok_or_else(|| io::Error::other(format!("{}: no address", u.host)))?;
        let tcp = TcpStream::connect_timeout(&addr, TIMEOUT)?;
        tcp.set_read_timeout(Some(TIMEOUT))?;
        tcp.set_write_timeout(Some(TIMEOUT))?;
        let name = ServerName::try_from(u.host.clone()).map_err(|e| io::Error::other(format!("{}: {e}", u.host)))?;
        let conn = ClientConnection::new(self.config.clone(), name).map_err(io::Error::other)?;
        let mut tls = StreamOwned::new(conn, tcp);
        tls.write_all(&http::request(method, &u, headers, body))?;
        tls.flush()?;
        let mut bytes = Vec::new();
        let mut chunk = [0u8; 16 * 1024];
        loop {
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
