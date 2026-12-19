//! How the app's router is served: with the security headers on every response, over
//! plain HTTP, and (with `tls`) over HTTPS, the plain address then sending visitors there.
//! Behind haplak-mux, every connection starts with a PROXY protocol header, read before
//! anything else (before the TLS handshake, for HTTPS), which gives the client's address.

use crate::core::security::Security;
use axum::Router;
use axum::http::{HeaderName, HeaderValue};
use axum::response::Response;
use std::sync::Arc;

/// `router`, with `security`'s headers added to every response that hasn't set its own.
pub fn secured(router: Router, security: Arc<Security>, https: bool) -> Router {
    let headers: Arc<Vec<(HeaderName, HeaderValue)>> = Arc::new(
        security
            .headers(https)
            .into_iter()
            .filter_map(|(name, value)| Some((HeaderName::from_static(name), HeaderValue::from_str(&value).ok()?)))
            .collect(),
    );
    router.layer(axum::middleware::map_response(move |mut response: Response| {
        let headers = headers.clone();
        async move {
            for (name, value) in headers.iter() {
                if !response.headers().contains_key(name) {
                    response.headers_mut().insert(name.clone(), value.clone());
                }
            }
            response
        }
    }))
}

pub use proxy::{HEADER_TIMEOUT, ProxyListener, read_header};

mod proxy {
    use haplak_config::core::proxy::{self, Decoded};
    use haplak_view::ClientListener;
    use std::net::SocketAddr;
    use std::time::Duration;
    use tokio::io::AsyncReadExt;
    use tokio::net::{TcpListener, TcpStream};
    use tokio::sync::mpsc;

    /// How long a connection may take to send its PROXY header.
    pub const HEADER_TIMEOUT: Duration = Duration::from_secs(5);

    /// How many connections, header read, may wait to be served.
    const BACKLOG: usize = 64;

    /// Reads a connection's PROXY protocol v2 header, and nothing after it (exactly the
    /// header's bytes, so the stream is left at the connection's own first byte). The
    /// client's address: the header's, or for a `LOCAL` header (the proxy's own, or `status`),
    /// `peer`, the connection's own.
    pub async fn read_header(stream: &mut TcpStream, peer: SocketAddr) -> std::io::Result<SocketAddr> {
        let mut buf = vec![0u8; proxy::FIXED];
        stream.read_exact(&mut buf).await?;
        loop {
            match proxy::decode(&buf).map_err(std::io::Error::other)? {
                Decoded::Header(h) => return Ok(h.client.unwrap_or(peer)),
                Decoded::Incomplete(len) => {
                    let have = buf.len();
                    buf.resize(len, 0);
                    stream.read_exact(&mut buf[have..]).await?;
                }
            }
        }
    }

    /// A listener whose connections start with a PROXY header, for `axum::serve`: each
    /// header is read in a task of its own, for up to [`HEADER_TIMEOUT`], and the
    /// connection's address is then the client's. Connections without one are dropped.
    pub struct ProxyListener {
        addr: SocketAddr,
        ready: mpsc::Receiver<(TcpStream, SocketAddr)>,
        accepting: tokio::task::JoinHandle<()>,
    }

    impl ProxyListener {
        pub fn new(tcp: TcpListener) -> std::io::Result<ProxyListener> {
            let addr = tcp.local_addr()?;
            let (send, ready) = mpsc::channel(BACKLOG);
            let accepting = tokio::spawn(async move {
                loop {
                    let Ok((mut stream, peer)) = tcp.accept().await else {
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        continue;
                    };
                    let send = send.clone();
                    tokio::spawn(async move {
                        if let Ok(Ok(client)) = tokio::time::timeout(HEADER_TIMEOUT, read_header(&mut stream, peer)).await {
                            let _ = send.send((stream, client)).await;
                        }
                    });
                }
            });
            Ok(ProxyListener { addr, ready, accepting })
        }
    }

    impl Drop for ProxyListener {
        fn drop(&mut self) {
            self.accepting.abort();
        }
    }

    impl axum::serve::Listener for ProxyListener {
        type Io = TcpStream;
        type Addr = SocketAddr;

        async fn accept(&mut self) -> (Self::Io, Self::Addr) {
            match self.ready.recv().await {
                Some(next) => next,
                None => std::future::pending().await,
            }
        }

        fn local_addr(&self) -> std::io::Result<SocketAddr> {
            Ok(self.addr)
        }
    }

    impl ClientListener for ProxyListener {}
}

#[cfg(feature = "tls")]
pub use tls::{TlsListener, redirect};

#[cfg(feature = "tls")]
mod tls {
    use axum::Router;
    use axum::http::{StatusCode, Uri, header};
    use axum::response::{IntoResponse, Response};
    use haplak_view::ClientListener;
    use std::net::SocketAddr;
    use std::sync::Arc;
    use tokio::net::{TcpListener, TcpStream};
    use tokio::sync::mpsc;
    use tokio_rustls::TlsAcceptor;
    use tokio_rustls::rustls::ServerConfig;
    use tokio_rustls::server::TlsStream;

    /// How many finished handshakes may wait to be served.
    const BACKLOG: usize = 64;

    /// A listener whose connections are TLS, for `axum::serve`. Each handshake runs in a
    /// task of its own (so a slow client delays no one else), for up to
    /// [`haplak_tls::HANDSHAKE_TIMEOUT`]; failed ones are dropped. With `proxy`, each
    /// connection's PROXY header is read first, within the same time.
    pub struct TlsListener {
        addr: SocketAddr,
        ready: mpsc::Receiver<(TlsStream<TcpStream>, SocketAddr)>,
        accepting: tokio::task::JoinHandle<()>,
    }

    impl TlsListener {
        pub fn new(tcp: TcpListener, config: Arc<ServerConfig>, proxy: bool) -> std::io::Result<TlsListener> {
            let addr = tcp.local_addr()?;
            let (send, ready) = mpsc::channel(BACKLOG);
            let acceptor = TlsAcceptor::from(config);
            let accepting = tokio::spawn(async move {
                loop {
                    let Ok((mut stream, peer)) = tcp.accept().await else {
                        // Out of file descriptors, say: wait, as axum's own listener does.
                        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                        continue;
                    };
                    let (acceptor, send) = (acceptor.clone(), send.clone());
                    tokio::spawn(async move {
                        let accepted = tokio::time::timeout(haplak_tls::HANDSHAKE_TIMEOUT, async {
                            let client = if proxy { super::proxy::read_header(&mut stream, peer).await? } else { peer };
                            Ok::<_, std::io::Error>((acceptor.accept(stream).await?, client))
                        });
                        if let Ok(Ok(next)) = accepted.await {
                            let _ = send.send(next).await;
                        }
                    });
                }
            });
            Ok(TlsListener { addr, ready, accepting })
        }
    }

    impl Drop for TlsListener {
        fn drop(&mut self) {
            self.accepting.abort();
        }
    }

    impl axum::serve::Listener for TlsListener {
        type Io = TlsStream<TcpStream>;
        type Addr = SocketAddr;

        async fn accept(&mut self) -> (Self::Io, Self::Addr) {
            match self.ready.recv().await {
                Some(next) => next,
                // The accepting task has gone: nothing more will come.
                None => std::future::pending().await,
            }
        }

        fn local_addr(&self) -> std::io::Result<SocketAddr> {
            Ok(self.addr)
        }
    }

    impl ClientListener for TlsListener {}

    /// What the plain HTTP address serves alongside HTTPS: `/up` (for `status` and load
    /// balancers), and for everything else, a redirect to the same address over HTTPS on
    /// `port`.
    pub fn redirect(up: Router, port: u16) -> Router {
        up.fallback(move |headers: axum::http::HeaderMap, uri: Uri| async move {
            let host = headers.get(header::HOST).and_then(|h| h.to_str().ok()).unwrap_or("");
            let path = uri.path_and_query().map(|p| p.as_str()).unwrap_or("/");
            match crate::core::https::location(host, path, port) {
                Some(to) => (StatusCode::PERMANENT_REDIRECT, [(header::LOCATION, to)]).into_response(),
                None => Response::builder().status(StatusCode::BAD_REQUEST).body("Use HTTPS.".into()).expect("a response"),
            }
        })
    }
}
