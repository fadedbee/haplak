//! The live pages open on a node, which it can tell to leave ("abandon ship"): as it stops, or
//! while it can't serve, so that they carry on at another node.

use crate::pure::figures::{Figures, Snapshot};
use crate::pure::leave::Leave;
use crate::pure::rehome::Rehome;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use tokio::sync::watch;

/// The live pages (WebSockets) open on this node. Cheap to clone: clones share them.
///
/// A [`SessionCookie`](crate::SessionCookie) carries one, and
/// [`Live::session_cookie`](crate::Live::session_cookie) takes it, so whatever holds the cookie
/// (`haplak::App` does) can tell the app's pages to leave without the app passing anything
/// else.
///
/// Told to [`leave`](Self::leave), each open page is sent a message saying why, spread over two
/// seconds, and its socket is closed; the browser connects again, to another node if it can. A
/// new socket is refused (`503`) until [`stay`](Self::stay).
#[derive(Clone)]
pub struct OpenPages {
    inner: Arc<Inner>,
}

struct Inner {
    /// How many are open now.
    open: Arc<AtomicUsize>,
    /// How many have opened, for spreading the message.
    opened: AtomicU64,
    leave: watch::Sender<Option<Leave>>,
    /// What this node is called, for the "Served by" line on error pages.
    node: OnceLock<String>,
    /// Where pages may move, once given.
    rehome: OnceLock<Rehome>,
    /// The nodes pages told to leave are sent to first.
    go: Mutex<Vec<String>>,
    /// Round trips, and sockets that came back, for `/metrics`.
    figures: Arc<Mutex<Figures>>,
}

impl Default for OpenPages {
    fn default() -> Self {
        OpenPages { inner: Arc::new(Inner { open: Arc::default(), opened: AtomicU64::new(0), leave: watch::Sender::new(None), node: OnceLock::new(), rehome: OnceLock::new(), go: Mutex::default(), figures: Arc::default() }) }
    }
}

impl std::fmt::Debug for OpenPages {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpenPages").field("open", &self.open()).field("leaving", &self.leaving()).finish()
    }
}

impl OpenPages {
    /// How many are open now.
    pub fn open(&self) -> usize {
        self.inner.open.load(Ordering::SeqCst)
    }

    /// Tells every open page to leave, and refuses new ones, until [`stay`](Self::stay).
    pub fn leave(&self, why: Leave) {
        self.leave_to(why, Vec::new());
    }

    /// As [`leave`](Self::leave), telling the pages to try `go` first (other nodes' names,
    /// nearest first), before a fresh name, if [`set_rehome`](Self::set_rehome) allows moving.
    pub fn leave_to(&self, why: Leave, go: Vec<String>) {
        *self.inner.go.lock().expect("go lock") = go;
        self.inner.leave.send_replace(Some(why));
    }

    /// Accepts pages again; those told to leave but not yet sent the message stay.
    pub fn stay(&self) {
        self.inner.leave.send_replace(None);
    }

    /// Why pages are being told to leave, if they are.
    pub fn leaving(&self) -> Option<Leave> {
        *self.inner.leave.borrow()
    }

    /// Names the node these pages are open on (once: later names are ignored), so that
    /// haplak-view's error pages say which node drew them ("Served by node0"), as an app's
    /// layout says on its live pages.
    pub fn set_node(&self, name: impl Into<String>) {
        let _ = self.inner.node.set(name.into());
    }

    /// The node's name, once [`set_node`](Self::set_node) has given it.
    pub fn node(&self) -> Option<&str> {
        self.inner.node.get().map(String::as_str)
    }

    /// Lets pages move to other nodes, as `rehome` says (once: later calls are ignored).
    /// haplak gives it from its config as a node starts; without it, a page whose node has gone
    /// reconnects by its own name, as the browser chooses.
    pub fn set_rehome(&self, rehome: Rehome) {
        let _ = self.inner.rehome.set(rehome);
    }

    /// Where pages may move, once [`set_rehome`](Self::set_rehome) has said.
    pub fn rehome(&self) -> Option<&Rehome> {
        self.inner.rehome.get()
    }

    /// The nodes pages told to leave try first: only those [`set_rehome`](Self::set_rehome)
    /// knows, so none without it.
    pub(crate) fn go(&self) -> Vec<String> {
        if self.rehome().is_none() {
            return Vec::new();
        }
        self.inner.go.lock().expect("go lock").clone()
    }

    /// What has been counted about the pages' sockets, for `/metrics`: the round trips this
    /// node's pings measure, and the sockets that came back after their page lost one (see
    /// [`crate::pure::figures`]).
    pub fn figures(&self) -> Snapshot {
        self.inner.figures.lock().expect("figures lock").snapshot()
    }

    /// Where the sockets count, for [`figures`](Self::figures).
    pub(crate) fn counts(&self) -> &Arc<Mutex<Figures>> {
        &self.inner.figures
    }

    /// Waits until no page is open, for at most `timeout`: whether none is.
    pub async fn closed(&self, timeout: Duration) -> bool {
        let deadline = tokio::time::Instant::now() + timeout;
        while self.open() > 0 {
            if tokio::time::Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        true
    }

    /// The count of open pages, for [`LiveContext::open_connections`](crate::LiveContext::open_connections).
    pub(crate) fn counter(&self) -> &Arc<AtomicUsize> {
        &self.inner.open
    }

    /// A newly opened page's number, and what it watches to be told to leave.
    pub(crate) fn opened(&self) -> (u64, watch::Receiver<Option<Leave>>) {
        (self.inner.opened.fetch_add(1, Ordering::SeqCst), self.inner.leave.subscribe())
    }
}
