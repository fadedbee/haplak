//! Serving TLS with the node's current certificate.  The resolver hands
//! rustls whatever certificate is current, so a renewal takes effect for
//! the next handshake without a restart; while there is none, handshakes
//! fail (the client gets a TLS alert).

use crate::store::Held;
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;
use rustls::{ServerConfig, ServerConnection, StreamOwned};
use std::io;
use std::net::TcpStream;
use std::sync::{Arc, RwLock};
use std::time::Duration;

/// A TLS connection accepted by [`accept`].
pub type TlsStream = StreamOwned<ServerConnection, TcpStream>;

/// The certificate to serve, swapped whenever a new one arrives, and when
/// it expires (unix seconds).
#[derive(Debug, Default)]
pub struct CertResolver {
    current: RwLock<Option<(Arc<CertifiedKey>, i64)>>,
}

impl ResolvesServerCert for CertResolver {
    fn resolve(&self, _hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        self.current.read().expect("resolver lock").as_ref().map(|(ck, _)| ck.clone())
    }
}

impl CertResolver {
    /// Serves `held` from the next handshake on.
    pub fn set(&self, held: &Held) -> Result<(), String> {
        let provider = rustls::crypto::ring::default_provider();
        let ck = CertifiedKey::from_der(held.chain.clone(), held.key.clone_key(), &provider).map_err(|e| e.to_string())?;
        *self.current.write().expect("resolver lock") = Some((Arc::new(ck), held.info.not_after));
        Ok(())
    }

    pub fn has_certificate(&self) -> bool {
        self.current.read().expect("resolver lock").is_some()
    }

    /// When the certificate served expires, in unix seconds; `None` while
    /// there is none.
    pub fn not_after(&self) -> Option<i64> {
        self.current.read().expect("resolver lock").as_ref().map(|(_, t)| *t)
    }
}

/// A server config for HTTP/1.1 over TLS 1.2 or 1.3, using `resolver`.
pub fn server_config(resolver: Arc<CertResolver>) -> Arc<ServerConfig> {
    let mut c = plain_config(resolver);
    c.alpn_protocols = vec![b"http/1.1".to_vec()];
    Arc::new(c)
}

/// As [`server_config`], for any protocol: no protocol names (ALPN) are negotiated.
pub fn stream_config(resolver: Arc<CertResolver>) -> Arc<ServerConfig> {
    Arc::new(plain_config(resolver))
}

fn plain_config(resolver: Arc<CertResolver>) -> ServerConfig {
    ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .expect("the ring provider supports the default versions")
        .with_no_client_auth()
        .with_cert_resolver(resolver)
}

/// Accepts TLS connections with the current certificate.
#[derive(Clone, Debug)]
pub struct Acceptor {
    pub(crate) config: Arc<ServerConfig>,
    pub(crate) resolver: Arc<CertResolver>,
    pub(crate) timeout: Duration,
}

impl Acceptor {
    /// Completes the server side of a TLS handshake on an accepted
    /// connection (failing while there is no certificate).
    pub fn accept(&self, tcp: TcpStream) -> io::Result<TlsStream> {
        accept(&self.config, tcp, self.timeout)
    }

    pub fn has_certificate(&self) -> bool {
        self.resolver.has_certificate()
    }
}

/// Completes the server side of a TLS handshake on `tcp`, within `timeout`.  The stream may
/// have spoken plain text first (STARTTLS), if none of the client's handshake has been read.
pub fn accept(config: &Arc<ServerConfig>, mut tcp: TcpStream, timeout: Duration) -> io::Result<TlsStream> {
    tcp.set_read_timeout(Some(timeout))?;
    tcp.set_write_timeout(Some(timeout))?;
    let mut conn = ServerConnection::new(config.clone()).map_err(io::Error::other)?;
    while conn.is_handshaking() {
        conn.complete_io(&mut tcp)?;
    }
    Ok(StreamOwned::new(conn, tcp))
}
