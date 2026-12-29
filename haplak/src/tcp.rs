//! The app's own work beside its pages: a protocol other than HTTP, on a TCP port of its own
//! ([`Context::serve_tcp`]), and whatever runs in the background ([`Context::run`]).

use crate::app::{Context, STOP_GRACE};
use haplak_config::{Counted, Full, Network, Open, Seldom};
pub use haplak_config::TcpLimits;
use std::future::Future;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::net::TcpStream;
use tokio::sync::watch;
use tokio::task::{JoinHandle, JoinSet};

/// The app's services, for [`crate::Running::stop`] to wait for; and how they're told.
#[derive(Clone)]
pub(crate) struct Services {
    stopped: watch::Receiver<bool>,
    running: Arc<Mutex<Vec<JoinHandle<()>>>>,
}

impl Services {
    pub(crate) fn new(stopped: watch::Receiver<bool>) -> Services {
        Services { stopped, running: Arc::default() }
    }

    pub(crate) fn take(&self) -> Vec<JoinHandle<()>> {
        std::mem::take(&mut self.running.lock().expect("services lock"))
    }
}

impl Context {
    /// Waits until the app is stopping, for a task the app started to finish its work.
    pub async fn stopped(&self) {
        let _ = self.services.stopped.clone().wait_for(|s| *s).await;
    }

    /// Whether the app is stopping.
    pub fn is_stopping(&self) -> bool {
        *self.services.stopped.borrow()
    }

    /// Runs `work`, the app's own, in the background for as long as the node runs: it should
    /// end soon after [`Context::stopped`] does. When the app stops, it has [`STOP_GRACE`],
    /// then is dropped, before the database stops.
    ///
    /// ```ignore
    /// let background = ctx.clone();
    /// ctx.run(async move {
    ///     loop {
    ///         tokio::select! {
    ///             _ = background.stopped() => return,
    ///             _ = tokio::time::sleep(Duration::from_secs(60)) => look_again(&background.db).await,
    ///         }
    ///     }
    /// });
    /// ```
    pub fn run(&self, work: impl Future<Output = ()> + Send + 'static) {
        let mut stopped = self.services.stopped.clone();
        let task = tokio::spawn(async move {
            let overdue = async {
                let _ = stopped.wait_for(|s| *s).await;
                tokio::time::sleep(STOP_GRACE).await;
            };
            tokio::select! {
                _ = work => {}
                _ = overdue => {}
            }
        });
        self.services.running.lock().expect("services lock").push(task);
    }

    /// Serves a protocol of the app's own on `addr`: each connection goes to `handler`, with
    /// the client's address, in a task of its own. The address bound (its port chosen, for
    /// port 0).
    ///
    /// Behind haplak-mux (the config's `proxy_protocol`), the connection's PROXY header has
    /// been read, and the address is the one it gives; `addr` must then be a loopback one.
    /// Connections past `limits` are closed at
    /// once. When the app stops, no more are accepted, and those open have [`STOP_GRACE`] to
    /// finish ([`Context::stopped`] tells a handler); then they are dropped.
    ///
    /// For TLS, or STARTTLS, wrap the stream with [`Context::tls`]'s `stream_config` and
    /// [`crate::tokio_rustls`].
    ///
    /// ```ignore
    /// ctx.serve_tcp("[::]:7".parse()?, TcpLimits::default(), |mut stream, client| async move {
    ///     let (mut r, mut w) = stream.split();
    ///     let _ = tokio::io::copy(&mut r, &mut w).await;
    /// })?;
    /// ```
    pub fn serve_tcp<H, F>(&self, addr: SocketAddr, limits: TcpLimits, handler: H) -> Result<SocketAddr, String>
    where
        H: Fn(TcpStream, SocketAddr) -> F + Send + Sync + 'static,
        F: Future<Output = ()> + Send + 'static,
    {
        if self.config.proxy_protocol {
            crate::config::behind_a_proxy("the address of each port the app serves", addr)?;
        }
        let err = |e: std::io::Error| format!("listening on {addr}: {e}");
        let listener = std::net::TcpListener::bind(addr).map_err(err)?;
        listener.set_nonblocking(true).map_err(err)?;
        let listener = tokio::net::TcpListener::from_std(listener).map_err(err)?;
        let bound = listener.local_addr().map_err(err)?;
        let (handler, open, proxy) = (Arc::new(handler), Arc::new(Mutex::new(Open::default())), self.config.proxy_protocol);
        let (seldom, node) = (Arc::new(Seldom::default()), self.node);
        let mut stopped = self.services.stopped.clone();
        let task = tokio::spawn(async move {
            let mut connections = JoinSet::new();
            loop {
                let accepted = tokio::select! {
                    _ = stopped.wait_for(|s| *s) => break,
                    Some(_) = connections.join_next() => continue,
                    a = listener.accept() => a,
                };
                let Ok((mut stream, peer)) = accepted else {
                    // Out of file descriptors, say.
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    continue;
                };
                let (handler, open, seldom) = (handler.clone(), open.clone(), seldom.clone());
                connections.spawn(async move {
                    let client = if proxy {
                        match tokio::time::timeout(crate::serving::HEADER_TIMEOUT, crate::serving::read_header(&mut stream, peer)).await {
                            Ok(Ok(client)) => client,
                            _ => return,
                        }
                    } else {
                        peer
                    };
                    let _counted = match Counted::enter(&open, Network::of(client.ip()), &limits) {
                        Ok(counted) => counted,
                        Err(full) => {
                            return seldom.tell(full, || match full {
                                Full::InAll => eprintln!("n{node}: {bound}: closing new connections, as {} are open", limits.total),
                                Full::Network => eprintln!("n{node}: {bound}: closing new connections from a network that has {} open", limits.per_network),
                            });
                        }
                    };
                    let _ = stream.set_nodelay(true);
                    handler(stream, client).await;
                });
            }
            drop(listener);
            let _ = tokio::time::timeout(STOP_GRACE, async { while connections.join_next().await.is_some() {} }).await;
        });
        self.services.running.lock().expect("services lock").push(task);
        Ok(bound)
    }
}
