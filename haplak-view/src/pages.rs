//! The live pages open on a node, which it can tell to leave ("abandon ship"): as it stops, or
//! while it can't serve, so that they carry on at another node; and which it can close, when the
//! sessions they were opened with end.

use crate::live_view::Session;
use crate::pure::figures::{Figures, Snapshot};
use crate::pure::leave::Leave;
use crate::pure::rehome::Rehome;
use std::collections::BTreeMap;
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
/// Told to [`leave`](Self::leave) as the node stops, each open page is sent a message saying why,
/// spread over two seconds, and its socket is closed; the browser connects again, to another node
/// if it can. A new socket is refused (`503`).
///
/// Told to leave because the node can't serve ([`Leave::CannotServe`]), each is sent the message,
/// but keeps its socket, as there may be nowhere to go: it says that changes can't be saved
/// ([`LIMITED_CLASS`](crate::LIMITED_CLASS)), and moves once another node can take it. New ones
/// are taken, and told the same, until [`stay`](Self::stay).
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
    /// Each open page, by its number, for closing those of a session that has ended.
    listed: Mutex<BTreeMap<u64, Listed>>,
    /// What this node is called, for the "Served by" line on error pages.
    node: OnceLock<String>,
    /// Where pages may move, once given.
    rehome: OnceLock<Rehome>,
    /// The nodes pages told to leave are sent to first.
    go: Mutex<Vec<String>>,
    /// Round trips, and sockets that came back, for `/metrics`.
    figures: Arc<Mutex<Figures>>,
}

/// An open page: the session its socket was opened with, and how to say that it has ended.
struct Listed {
    session: Arc<Session>,
    ended: watch::Sender<bool>,
}

/// A newly opened page, listed until this is dropped.
pub(crate) struct Opened {
    pages: OpenPages,
    /// How many had opened on the node before it.
    pub number: u64,
    /// Why it's told to leave the node, if it is.
    pub leave: watch::Receiver<Option<Leave>>,
    /// Whether its session has ended.
    pub ended: watch::Receiver<bool>,
}

impl Drop for Opened {
    fn drop(&mut self) {
        self.pages.inner.listed.lock().expect("listed lock").remove(&self.number);
    }
}

impl Default for OpenPages {
    fn default() -> Self {
        OpenPages { inner: Arc::new(Inner { open: Arc::default(), opened: AtomicU64::new(0), leave: watch::Sender::new(None), listed: Mutex::default(), node: OnceLock::new(), rehome: OnceLock::new(), go: Mutex::default(), figures: Arc::default() }) }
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

    /// Tells every open page to leave, and new ones too (or if the node is stopping, refuses
    /// them), until [`stay`](Self::stay).
    pub fn leave(&self, why: Leave) {
        self.leave_to(why, Vec::new());
    }

    /// As [`leave`](Self::leave), telling the pages to try `go` first (other nodes' names,
    /// nearest first), before a fresh name, if [`set_rehome`](Self::set_rehome) allows moving.
    pub fn leave_to(&self, why: Leave, go: Vec<String>) {
        *self.inner.go.lock().expect("go lock") = go;
        self.inner.leave.send_replace(Some(why));
    }

    /// Accepts pages again; those still here stay, and are told so if they'd been told to leave.
    pub fn stay(&self) {
        self.inner.leave.send_replace(None);
    }

    /// Why pages are being told to leave, if they are.
    pub fn leaving(&self) -> Option<Leave> {
        *self.inner.leave.borrow()
    }

    /// Closes the open pages whose session `ended` picks, as Phoenix does by `live_socket_id`: how
    /// many. For when a session has stopped being good, or good for as much (logged out
    /// everywhere, or no longer an admin), as `on_mount` is otherwise asked only as a page
    /// mounts. haplak-auth calls it on every node; an app with sessions of its own calls it where
    /// it ends them.
    ///
    /// Such a page does nothing more from then on (a handler already running finishes), and its
    /// socket closes a second or two later. The browser connects again with the cookie it has by
    /// then, so a page whose session has only been replaced comes back, and for any other
    /// `on_mount` says where it goes.
    pub fn close_where(&self, ended: impl Fn(&Session) -> bool) -> usize {
        // Asked without the lock, so that a slow answer holds up no page that's opening.
        let open: Vec<(u64, Arc<Session>)> = self.inner.listed.lock().expect("listed lock").iter().map(|(n, l)| (*n, l.session.clone())).collect();
        let over: Vec<u64> = open.into_iter().filter(|(_, session)| ended(session)).map(|(n, _)| n).collect();
        let listed = self.inner.listed.lock().expect("listed lock");
        let over: Vec<&Listed> = over.iter().filter_map(|n| listed.get(n)).collect();
        for page in &over {
            page.ended.send_replace(true);
        }
        over.len()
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

    /// Lists a newly opened page, whose socket was opened with `session`.
    pub(crate) fn opened(&self, session: &Session) -> Opened {
        let number = self.inner.opened.fetch_add(1, Ordering::SeqCst);
        let (tx, ended) = watch::channel(false);
        self.inner.listed.lock().expect("listed lock").insert(number, Listed { session: Arc::new(session.clone()), ended: tx });
        Opened { pages: self.clone(), number, leave: self.inner.leave.subscribe(), ended }
    }
}
