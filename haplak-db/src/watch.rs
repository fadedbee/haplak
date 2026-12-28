//! Watches: after the applier commits, it sends each row a transaction changed to every
//! watcher whose model and key range it falls in, in log order. Every node applies the same
//! log, so every node sends the same events in the same order.
//!
//! A watcher is a bounded channel ([`WATCH_CAPACITY`] events). The applier never waits for
//! one: a watcher whose channel is full is dropped and told it lagged
//! ([`Event::Lagged`]), and should read afresh and watch again. So a slow page never holds
//! the database up. A node that installs a snapshot (it was away while the log was
//! compacted) tells every watcher it lagged, too.
//!
//! A watch of a query ([`crate::Database::watch_query`]) shows a row as the query sees it: one
//! that comes to match it arrives as inserted, and one that stops matching as deleted.
//!
//! The simplest way to keep a page up to date is to treat an event as "something you show
//! changed" and read the query again; then nothing can be missed between reading and
//! watching, as long as the watch is made first.

use crate::pure::apply::Change;
use crate::pure::envelope::{EntryRange, KeyRange, TableId};
use crate::pure::key::Key;
use crate::pure::store::Row;
use crate::model::{decode, Model};
use crate::Error;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::sync::mpsc;

/// Events a watcher may hold before it counts as lagging.
pub const WATCH_CAPACITY: usize = 1024;

/// Which rows of a model a watcher wants.
#[derive(Clone, Debug)]
pub(crate) enum Filter {
    /// Rows whose primary key is in the range.
    Rows(KeyRange),
    /// Rows whose entry in this secondary index is in the range, before or after the change.
    Index(String, EntryRange),
    /// Rows any of these want (a query's ranges, one for each value of an `IN`).
    Any(Vec<Filter>),
}

impl Filter {
    fn matches(&self, change: &Change) -> bool {
        change.old.iter().chain(change.new.iter()).any(|r| self.holds(&change.key, r))
    }

    /// Whether it wants row `row`, with primary key `key`, as it is.
    fn holds(&self, key: &Key, row: &Row) -> bool {
        match self {
            Filter::Rows(range) => range.contains(key),
            Filter::Index(index, range) => row.indexes.iter().any(|ik| ik.index == *index && range.contains(&ik.key, key)),
            Filter::Any(filters) => filters.iter().any(|f| f.holds(key, row)),
        }
    }
}

/// What a watch of a query wants of each row: to be in its ranges, and to pass its filters.
pub(crate) struct Watched<M> {
    pub filter: Filter,
    pub keep: Arc<dyn Fn(&M) -> bool + Send + Sync>,
}

/// A change, with the slot it was decided in.
#[derive(Clone, Debug)]
pub(crate) struct Changed {
    slot: u64,
    change: Change,
}

struct Watcher {
    /// What it wants: rows of each model a filter passes (several models for a view's watch:
    /// its rows, and the rows whose totals it shows).
    wants: Vec<(TableId, Filter)>,
    tx: mpsc::Sender<Changed>,
    lagged: Arc<AtomicBool>,
}

/// Every watcher of one database, for the applier.
#[derive(Default)]
pub(crate) struct Watchers {
    list: Vec<Watcher>,
}

impl Watchers {
    /// Whether anyone is watching (if not, the applier needn't collect changes).
    pub fn any(&self) -> bool {
        !self.list.is_empty()
    }

    fn add(&mut self, model: TableId, filter: Filter) -> (mpsc::Receiver<Changed>, Arc<AtomicBool>) {
        self.add_all(vec![(model, filter)])
    }

    fn add_all(&mut self, wants: Vec<(TableId, Filter)>) -> (mpsc::Receiver<Changed>, Arc<AtomicBool>) {
        let (tx, rx) = mpsc::channel(WATCH_CAPACITY);
        let lagged = Arc::new(AtomicBool::new(false));
        self.list.push(Watcher { wants, tx, lagged: lagged.clone() });
        (rx, lagged)
    }

    /// Drops every watcher, telling each it lagged: the database was replaced by a
    /// snapshot, so changes were skipped.
    pub fn reset(&mut self) {
        for w in self.list.drain(..) {
            w.lagged.store(true, Ordering::Relaxed);
        }
    }

    /// Sends `slot`'s changes to the watchers that want them. A full watcher is dropped (and
    /// told it lagged), and so is one nobody reads any more.
    pub fn deliver(&mut self, slot: u64, changes: &[Change]) {
        self.list.retain(|w| {
            for change in changes.iter().filter(|c| w.wants.iter().any(|(m, f)| c.model == *m && f.matches(c))) {
                match w.tx.try_send(Changed { slot, change: change.clone() }) {
                    Ok(()) => {}
                    Err(mpsc::error::TrySendError::Full(_)) => {
                        w.lagged.store(true, Ordering::Relaxed);
                        return false;
                    }
                    Err(mpsc::error::TrySendError::Closed(_)) => return false,
                }
            }
            !w.tx.is_closed()
        });
    }
}

/// Registers a watcher of model `M`.
pub(crate) fn watch<M: Model>(watchers: &std::sync::Mutex<Watchers>, filter: Filter) -> Watch<M> {
    let (rx, lagged) = watchers.lock().unwrap().add(M::TABLE_ID, filter);
    Watch { rx, lagged, told: false, query: None }
}

/// Registers a watcher of a query of model `M`.
pub(crate) fn watch_query<M: Model>(watchers: &std::sync::Mutex<Watchers>, query: Watched<M>) -> Watch<M> {
    let (rx, lagged) = watchers.lock().unwrap().add(M::TABLE_ID, query.filter.clone());
    Watch { rx, lagged, told: false, query: Some(query) }
}

/// Registers a watcher of a view: its model's rows in `range`, and the rows of each summed
/// model whose entry in the sum's index (a reference to the view's model) is in `range`.
pub(crate) fn watch_view<V: crate::view::View>(watchers: &std::sync::Mutex<Watchers>, range: KeyRange) -> ViewWatch<V> {
    let mut wants = vec![(<V::Of as Model>::TABLE_ID, Filter::Rows(range.clone()))];
    wants.extend(V::summed().into_iter().map(|s| (s.model, Filter::Index(s.by.to_string(), range.clone().into()))));
    let (rx, lagged) = watchers.lock().unwrap().add_all(wants);
    ViewWatch { rx, lagged, told: false, view: std::marker::PhantomData }
}

/// What a watch of a view sees: that something it shows may have changed (its row, or one of
/// its totals), and in which slot. Read the view again to see what.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ViewEvent {
    Changed { slot: u64 },
    /// As [`Event::Lagged`]: events were missed. Read afresh, and watch again.
    Lagged,
}

/// A watch of a view ([`crate::Database::watch`] of a `#[haplak_db::db_view]`): an event when
/// one of its rows changes, or when a row the view totals is added, changed or removed (a
/// basket line of one of its products). An event may come when the totals didn't change (a
/// line's other fields did): it says only that something it shows may have.
pub struct ViewWatch<V> {
    rx: mpsc::Receiver<Changed>,
    lagged: Arc<AtomicBool>,
    told: bool,
    view: std::marker::PhantomData<fn() -> V>,
}

impl<V> ViewWatch<V> {
    fn ended(&mut self) -> Option<Result<ViewEvent, Error>> {
        if self.lagged.load(Ordering::Relaxed) && !self.told {
            self.told = true;
            return Some(Ok(ViewEvent::Lagged));
        }
        None
    }

    /// The next event; `None` once the watch has ended.
    pub async fn next(&mut self) -> Option<Result<ViewEvent, Error>> {
        match self.rx.recv().await {
            Some(c) => Some(Ok(ViewEvent::Changed { slot: c.slot })),
            None => self.ended(),
        }
    }

    /// As [`ViewWatch::next`], blocking the thread (not from async code).
    pub fn blocking_next(&mut self) -> Option<Result<ViewEvent, Error>> {
        match self.rx.blocking_recv() {
            Some(c) => Some(Ok(ViewEvent::Changed { slot: c.slot })),
            None => self.ended(),
        }
    }

    /// The next event if one is waiting, without waiting.
    pub fn try_next(&mut self) -> Option<Result<ViewEvent, Error>> {
        match self.rx.try_recv() {
            Ok(c) => Some(Ok(ViewEvent::Changed { slot: c.slot })),
            Err(mpsc::error::TryRecvError::Empty) => None,
            Err(mpsc::error::TryRecvError::Disconnected) => self.ended(),
        }
    }

    /// As [`Watch::forward`]: calls `f` with each event, on a tokio task, until `f` returns
    /// false or the watch ends.
    pub fn forward(mut self, mut f: impl FnMut(Result<ViewEvent, Error>) -> bool + Send + 'static) -> tokio::task::JoinHandle<()>
    where
        V: 'static,
    {
        tokio::spawn(async move {
            while let Some(e) = self.next().await {
                if !f(e) {
                    break;
                }
            }
        })
    }
}

/// A row of model `M` that a committed transaction changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event<M> {
    Inserted { slot: u64, new: M },
    Updated { slot: u64, old: M, new: M },
    Deleted { slot: u64, old: M },
    /// This watcher fell behind and was dropped, or this node installed a snapshot of a
    /// peer's database: events were missed. Read afresh, and watch again. Nothing follows
    /// it.
    Lagged,
}

impl<M> Event<M> {
    /// The slot the change was decided in (`None` for `Lagged`): a token for
    /// `Freshness::AtLeast`.
    pub fn slot(&self) -> Option<u64> {
        match self {
            Event::Inserted { slot, .. } | Event::Updated { slot, .. } | Event::Deleted { slot, .. } => Some(*slot),
            Event::Lagged => None,
        }
    }
}

/// A stream of a model's changes (see the module's docs). Dropping it stops the watching.
pub struct Watch<M> {
    rx: mpsc::Receiver<Changed>,
    lagged: Arc<AtomicBool>,
    /// Whether `Lagged` has been reported.
    told: bool,
    /// For a watch of a query: what it wants of a row.
    query: Option<Watched<M>>,
}

impl<M: Model> Watch<M> {
    /// The event for a change, if it shows one: a watch of a query shows a row only as the
    /// query sees it, so a change to rows it sees neither before nor after shows nothing.
    fn event(&self, c: Changed) -> Option<Result<Event<M>, Error>> {
        let slot = c.slot;
        let key = c.change.key;
        let side = |row: Option<Row>| -> Result<Option<M>, Error> {
            match (row, &self.query) {
                (Some(r), None) => Ok(Some(decode(&r.value)?)),
                (Some(r), Some(q)) if q.filter.holds(&key, &r) => {
                    let m: M = decode(&r.value)?;
                    Ok((q.keep)(&m).then_some(m))
                }
                _ => Ok(None),
            }
        };
        let (old, new) = match (side(c.change.old), side(c.change.new)) {
            (Ok(old), Ok(new)) => (old, new),
            (Err(e), _) | (_, Err(e)) => return Some(Err(e)),
        };
        Some(Ok(match (old, new) {
            (None, Some(new)) => Event::Inserted { slot, new },
            (Some(old), Some(new)) => Event::Updated { slot, old, new },
            (Some(old), None) => Event::Deleted { slot, old },
            (None, None) => return None,
        }))
    }

    /// What comes after the channel ends: `Lagged` once if it lagged, then nothing.
    fn ended(&mut self) -> Option<Result<Event<M>, Error>> {
        if self.lagged.load(Ordering::Relaxed) && !self.told {
            self.told = true;
            return Some(Ok(Event::Lagged));
        }
        None
    }

    /// The next event; `None` once the watch has ended (the database stopped, or after
    /// `Lagged`).
    pub async fn next(&mut self) -> Option<Result<Event<M>, Error>> {
        loop {
            match self.rx.recv().await {
                Some(c) => {
                    if let Some(e) = self.event(c) {
                        return Some(e);
                    }
                }
                None => return self.ended(),
            }
        }
    }

    /// As [`Watch::next`], blocking the thread (not from async code).
    pub fn blocking_next(&mut self) -> Option<Result<Event<M>, Error>> {
        loop {
            match self.rx.blocking_recv() {
                Some(c) => {
                    if let Some(e) = self.event(c) {
                        return Some(e);
                    }
                }
                None => return self.ended(),
            }
        }
    }

    /// The next event if one is waiting, without waiting.
    pub fn try_next(&mut self) -> Option<Result<Event<M>, Error>> {
        loop {
            match self.rx.try_recv() {
                Ok(c) => {
                    if let Some(e) = self.event(c) {
                        return Some(e);
                    }
                }
                Err(mpsc::error::TryRecvError::Empty) => return None,
                Err(mpsc::error::TryRecvError::Disconnected) => return self.ended(),
            }
        }
    }

    /// Calls `f` with each event, on a tokio task, until `f` returns false or the watch ends:
    /// for a live page, `f` sends its view a message (and returns false once the tab has
    /// gone). Call it from within a tokio runtime.
    pub fn forward(mut self, mut f: impl FnMut(Result<Event<M>, Error>) -> bool + Send + 'static) -> tokio::task::JoinHandle<()>
    where
        M: Send,
    {
        tokio::spawn(async move {
            while let Some(e) = self.next().await {
                if !f(e) {
                    break;
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reset_tells_every_watcher_it_lagged() {
        let mut w = Watchers::default();
        let (mut rx, lagged) = w.add(1, Filter::Rows(KeyRange::all()));
        w.reset();
        assert!(!w.any());
        assert!(lagged.load(Ordering::Relaxed));
        assert!(rx.try_recv().is_err(), "its channel has ended");
    }
}
