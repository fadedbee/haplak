//! Watches: after the applier commits, it tells every watcher that wants a row a transaction
//! changed, in log order. Every node applies the same log, so every node tells its watchers of
//! the same changes in the same order. There are two kinds.
//!
//! A [`Stale`](crate::Stale) says only that something it watches has changed, for whoever then
//! reads it again: a page. It holds no rows, so it can't fill up, and it misses nothing.
//!
//! A [`Watch`] gives the rows themselves, as events, for code that wants each one. It is a
//! bounded channel ([`WATCH_CAPACITY`] events), and the applier never waits for one: a watcher
//! whose channel is full is dropped and told it lagged ([`Event::Lagged`]), and must read afresh
//! and watch again, or it hears nothing more. So slow code never holds the database up. A node
//! that installs a snapshot (it was away while the log was compacted) tells every one of these
//! watchers that it lagged, too.
//!
//! A watch of a query ([`crate::Database::watch_query`]) shows a row as the query sees it: one
//! that comes to match it arrives as inserted, and one that stops matching as deleted.
//!
//! Make a watch before reading what it's of; then nothing can be missed between the two.

use crate::pure::apply::Change;
use crate::pure::envelope::{KeyRange, TableId, Value};
use crate::pure::key::{decode_key, Key};
use crate::pure::store::Row;
use crate::pure::watched::{view_keys, Totals, Wants};
use crate::model::{decode, Model};
use crate::view::View;
use crate::Error;
use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::{mpsc, Notify};

pub(crate) use crate::pure::watched::Filter;

/// Events a watcher may hold before it counts as lagging.
pub const WATCH_CAPACITY: usize = 1024;

/// The slots whose changes are kept, for a read to be watched from the slot it read at, and the
/// most changes kept of them.
const RECENT_SLOTS: usize = 256;
const RECENT_CHANGES: usize = 10_000;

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

/// Where a watcher of events has them sent.
enum Events {
    /// Each changed row that `filter` wants.
    Rows { model: TableId, filter: Filter, tx: mpsc::Sender<Changed> },
    /// The keys of a view's rows that each slot changed: of model `of`'s in `range`, or with a
    /// total that moved.
    View { of: TableId, range: KeyRange, totals: Vec<Totals>, tx: mpsc::Sender<(u64, Vec<Key>)> },
}

impl Events {
    /// Sends what it wants of a slot's changes. An error if it's full, or nobody reads it.
    fn send(&self, slot: u64, changes: &[Change]) -> Result<(), Full> {
        let full = |full: bool| if full { Full::Yes } else { Full::Gone };
        match self {
            Events::Rows { model, filter, tx } => {
                for change in changes.iter().filter(|c| c.model == *model && filter.matches(c)) {
                    tx.try_send(Changed { slot, change: change.clone() }).map_err(|e| full(matches!(e, mpsc::error::TrySendError::Full(_))))?;
                }
                if tx.is_closed() { Err(Full::Gone) } else { Ok(()) }
            }
            Events::View { of, range, totals, tx } => {
                let keys = view_keys(changes, *of, range, totals);
                if !keys.is_empty() {
                    tx.try_send((slot, keys)).map_err(|e| full(matches!(e, mpsc::error::TrySendError::Full(_))))?;
                }
                if tx.is_closed() { Err(Full::Gone) } else { Ok(()) }
            }
        }
    }
}

/// Why a watcher of events is dropped.
enum Full {
    Yes,
    Gone,
}

struct Watcher {
    events: Events,
    lagged: Arc<AtomicBool>,
}

/// How a [`Stale`](crate::Stale) is told.
#[derive(Default)]
pub(crate) struct Wake {
    stale: AtomicBool,
    stopped: AtomicBool,
    notify: Notify,
}

impl Wake {
    fn wake(&self) {
        self.stale.store(true, Ordering::SeqCst);
        self.notify.notify_one();
    }

    /// Whether it has been told since it last said so.
    pub fn take(&self) -> bool {
        self.stale.swap(false, Ordering::SeqCst)
    }

    /// Waits until it's told: false once the database has stopped.
    pub async fn told(&self) -> bool {
        loop {
            if self.take() {
                return true;
            }
            if self.stopped.load(Ordering::SeqCst) {
                return false;
            }
            self.notify.notified().await;
        }
    }
}

/// What a [`Stale`](crate::Stale) watches.
struct Reader {
    wake: Arc<Wake>,
    /// What it was told to watch.
    fixed: Wants,
    /// What its latest reads read.
    read: Wants,
    /// What the ones before them did, while it's reading again.
    before: Option<Wants>,
    /// Whether one of the latest reads failed, so that those before still count.
    failed: bool,
}

impl Reader {
    fn wants(&self, change: &Change) -> bool {
        self.fixed.matches(change) || self.read.matches(change) || self.before.as_ref().is_some_and(|w| w.matches(change))
    }
}

/// Every watcher of one database, for the applier.
#[derive(Default)]
pub(crate) struct Watchers {
    events: Vec<Watcher>,
    readers: BTreeMap<u64, Reader>,
    last_id: u64,
    /// The latest slots' changes, without the rows' values: every change from slot
    /// `recent_from` on.
    recent: VecDeque<(u64, Vec<Change>)>,
    recent_from: u64,
    stopped: bool,
}

impl Watchers {
    fn add(&mut self, events: Events) -> Arc<AtomicBool> {
        let lagged = Arc::new(AtomicBool::new(false));
        if !self.stopped {
            self.events.push(Watcher { events, lagged: lagged.clone() });
        }
        lagged
    }

    /// The database was replaced by a snapshot, with every slot before `next_slot` applied, so
    /// changes were skipped: drops every watcher of events, telling each it lagged, and tells
    /// the others that what they watch may have changed.
    pub fn reset(&mut self, next_slot: u64) {
        for w in self.events.drain(..) {
            w.lagged.store(true, Ordering::Relaxed);
        }
        self.recent.clear();
        self.recent_from = next_slot;
        for r in self.readers.values() {
            r.wake.wake();
        }
    }

    /// The database has stopped: nothing it holds will change.
    pub fn stop(&mut self) {
        self.stopped = true;
        self.events.clear();
        for r in self.readers.values() {
            r.wake.stopped.store(true, Ordering::SeqCst);
            r.wake.notify.notify_one();
        }
    }

    /// Tells the watchers that want them of `slot`'s changes. A watcher of events that is full
    /// is dropped (and told it lagged), and so is one nobody reads any more.
    pub fn deliver(&mut self, slot: u64, mut changes: Vec<Change>) {
        self.events.retain(|w| match w.events.send(slot, &changes) {
            Ok(()) => true,
            Err(Full::Yes) => {
                w.lagged.store(true, Ordering::Relaxed);
                false
            }
            Err(Full::Gone) => false,
        });
        for r in self.readers.values() {
            if changes.iter().any(|c| r.wants(c)) {
                r.wake.wake();
            }
        }
        for row in changes.iter_mut().flat_map(|c| [&mut c.old, &mut c.new]).flatten() {
            row.value = Value::Postcard(Vec::new());
        }
        self.recent.push_back((slot, changes));
        while self.recent.len() > RECENT_SLOTS || self.recent.iter().map(|(_, c)| c.len()).sum::<usize>() > RECENT_CHANGES {
            let Some((slot, _)) = self.recent.pop_front() else { break };
            self.recent_from = slot + 1;
        }
    }

    /// A watcher that watches nothing yet.
    pub fn add_reader(&mut self) -> (u64, Arc<Wake>) {
        self.last_id += 1;
        let wake = Arc::new(Wake::default());
        wake.stopped.store(self.stopped, Ordering::SeqCst);
        self.readers.insert(self.last_id, Reader { wake: wake.clone(), fixed: Wants::default(), read: Wants::default(), before: None, failed: false });
        (self.last_id, wake)
    }

    pub fn remove_reader(&mut self, id: u64) {
        self.readers.remove(&id);
    }

    pub fn watch(&mut self, id: u64, wants: Wants) {
        if let Some(r) = self.readers.get_mut(&id) {
            r.fixed.extend(wants);
        }
    }

    /// Reader `id` is about to read everything again.
    pub fn begin(&mut self, id: u64) {
        if let Some(r) = self.readers.get_mut(&id) {
            let mut before = std::mem::take(&mut r.read);
            before.extend(r.before.take().unwrap_or_default());
            (r.before, r.failed) = (Some(before), false);
        }
    }

    /// It has read `wants`, with every slot before `next_slot` applied. Tells it at once if any
    /// of that has changed since, or may have.
    pub fn has_read(&mut self, id: u64, wants: Wants, next_slot: u64, failed: bool) {
        let Some(r) = self.readers.get_mut(&id) else { return };
        let missed = next_slot < self.recent_from || self.recent.iter().any(|(slot, changes)| *slot >= next_slot && changes.iter().any(|c| wants.matches(c)));
        r.read.extend(wants);
        r.failed |= failed;
        if missed {
            r.wake.wake();
        }
    }

    /// It has read everything again: what it read before no longer matters, unless some of the
    /// latest reads failed.
    pub fn finish(&mut self, id: u64) {
        if let Some(r) = self.readers.get_mut(&id)
            && let Some(before) = r.before.take()
            && r.failed
        {
            r.read.extend(before);
        }
    }

    /// How many are watching.
    #[cfg(feature = "testing")]
    pub fn count(&self) -> usize {
        self.events.len() + self.readers.len()
    }
}

/// Registers a watcher of model `M`.
pub(crate) fn watch<M: Model>(watchers: &Mutex<Watchers>, filter: Filter) -> Watch<M> {
    let (tx, rx) = mpsc::channel(WATCH_CAPACITY);
    let lagged = watchers.lock().unwrap().add(Events::Rows { model: M::TABLE_ID, filter, tx });
    Watch { rx, lagged, told: false, query: None }
}

/// Registers a watcher of a query of model `M`.
pub(crate) fn watch_query<M: Model>(watchers: &Mutex<Watchers>, query: Watched<M>) -> Watch<M> {
    let watch = watch(watchers, query.filter.clone());
    Watch { query: Some(query), ..watch }
}

/// Registers a watcher of a view: its model's rows in `range`, and the totals of each group of
/// its sums (a reference to the view's model) that is in `range`.
pub(crate) fn watch_view<V: View>(watchers: &Mutex<Watchers>, range: KeyRange) -> ViewWatch<V> {
    let totals = V::summed().iter().map(|s| Totals { model: s.model, sum: s.sum, by: s.by }).collect();
    let (tx, rx) = mpsc::channel(WATCH_CAPACITY);
    let lagged = watchers.lock().unwrap().add(Events::View { of: <V::Of as Model>::TABLE_ID, range, totals, tx });
    ViewWatch { rx, lagged, told: false, view: std::marker::PhantomData }
}

/// What a [`Watch`] or a [`ViewWatch`] of a range of keys would be of, for a
/// [`Stale`](crate::Stale) to watch.
#[doc(hidden)]
pub trait WatchOf {
    #[doc(hidden)]
    fn wants(db: &crate::Database, range: KeyRange) -> Result<Wants, Error>;
}

impl<M: Model> WatchOf for Watch<M> {
    fn wants(db: &crate::Database, range: KeyRange) -> Result<Wants, Error> {
        db.known::<M>()?;
        Ok((M::TABLE_ID, Filter::Rows(range)).into())
    }
}

impl<V: View> WatchOf for ViewWatch<V> {
    fn wants(db: &crate::Database, range: KeyRange) -> Result<Wants, Error> {
        db.known::<V::Of>()?;
        let mut wants = Wants::from((<V::Of as Model>::TABLE_ID, Filter::Rows(range.clone())));
        for s in V::summed() {
            wants.add(s.model, Filter::Sum { sum: s.sum.to_string(), groups: Some((s.by.to_string(), range.clone())) });
        }
        Ok(wants)
    }
}

/// What a watch of a view sees: which of its rows may have changed, in one slot of the log (a
/// row itself, or one of its totals). Read them again to see how.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ViewEvent<K> {
    /// The rows with these keys, each once, in key order. (One that isn't there any more has
    /// been deleted.)
    Changed { slot: u64, keys: Vec<K> },
    /// As [`Event::Lagged`]: events were missed. Read afresh, and watch again.
    Lagged,
}

/// A watch of a view ([`crate::Database::watch`] of a `#[haplak_db::db_view]`): an event for each
/// slot that changes some of its rows, or some of the totals it shows for them (a basket line of
/// one of its products is added, taken out, or has another quantity). A page that shows a view
/// is simpler with a [`Stale`](crate::Stale).
pub struct ViewWatch<V> {
    rx: mpsc::Receiver<(u64, Vec<Key>)>,
    lagged: Arc<AtomicBool>,
    told: bool,
    view: std::marker::PhantomData<fn() -> V>,
}

type NextViewEvent<V> = Option<Result<ViewEvent<<V as crate::Readable>::Key>, Error>>;

impl<V: View> ViewWatch<V> {
    fn event((slot, keys): (u64, Vec<Key>)) -> Result<ViewEvent<V::Key>, Error> {
        let shape = <V::Of as Model>::fields().key_shape().ok_or_else(|| Error::Decode(format!("{} doesn't describe its key", V::NAME)))?;
        let key = |k: &Key| crate::pure::json::from_json(decode_key(k, &shape)?).map_err(|e| e.to_string());
        let keys = keys.iter().map(key).collect::<Result<Vec<_>, String>>();
        keys.map(|keys| ViewEvent::Changed { slot, keys }).map_err(|e| Error::Decode(format!("a key of {}: {e}", V::NAME)))
    }

    fn ended(&mut self) -> NextViewEvent<V> {
        if self.lagged.load(Ordering::Relaxed) && !self.told {
            self.told = true;
            return Some(Ok(ViewEvent::Lagged));
        }
        None
    }

    /// The next event; `None` once the watch has ended.
    pub async fn next(&mut self) -> NextViewEvent<V> {
        match self.rx.recv().await {
            Some(c) => Some(Self::event(c)),
            None => self.ended(),
        }
    }

    /// As [`ViewWatch::next`], blocking the thread (not from async code).
    pub fn blocking_next(&mut self) -> NextViewEvent<V> {
        match self.rx.blocking_recv() {
            Some(c) => Some(Self::event(c)),
            None => self.ended(),
        }
    }

    /// The next event if one is waiting, without waiting.
    pub fn try_next(&mut self) -> NextViewEvent<V> {
        match self.rx.try_recv() {
            Ok(c) => Some(Self::event(c)),
            Err(mpsc::error::TryRecvError::Empty) => None,
            Err(mpsc::error::TryRecvError::Disconnected) => self.ended(),
        }
    }

    /// As [`Watch::forward`]: calls `f` with each event, on a tokio task, until `f` returns
    /// false or the watch ends.
    pub fn forward(mut self, mut f: impl FnMut(Result<ViewEvent<V::Key>, Error>) -> bool + Send + 'static) -> tokio::task::JoinHandle<()>
    where
        V: 'static,
        V::Key: Send,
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
    /// for a live page that wants each row, `f` sends its view the event (and returns false once
    /// the tab has gone). The last may be [`Event::Lagged`]: then the page must read afresh, and
    /// watch again. Call it from within a tokio runtime.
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
    use crate::pure::key::ToKey;

    fn change(key: u32) -> Change {
        let row = Row { version: 0, model_version: 1, value: Value::Json("{}".into()), indexes: Vec::new(), sums: BTreeMap::new() };
        Change { model: 1, key: key.to_key(), old: None, new: Some(row) }
    }

    fn row(key: u32) -> Wants {
        (1, Filter::Rows(KeyRange::only(&key.to_key()))).into()
    }

    #[test]
    fn a_reset_ends_every_watch_of_events_and_wakes_the_others() {
        let mut w = Watchers::default();
        let (tx, mut rx) = mpsc::channel(1);
        let lagged = w.add(Events::Rows { model: 1, filter: Filter::Rows(KeyRange::all()), tx });
        let (id, wake) = w.add_reader();
        w.reset(5);
        assert!(lagged.load(Ordering::Relaxed));
        assert!(rx.try_recv().is_err(), "its channel has ended");
        assert!(wake.take());
        w.watch(id, row(1));
        w.deliver(5, vec![change(1)]);
        assert!(wake.take(), "it still watches");
    }

    #[test]
    fn a_read_is_watched_from_the_slot_it_read_at() {
        let mut w = Watchers::default();
        let (id, wake) = w.add_reader();
        w.deliver(3, vec![change(1)]);
        w.has_read(id, row(1), 4, false);
        assert!(!wake.take(), "it saw slot 3");
        w.has_read(id, row(1), 3, false);
        assert!(wake.take(), "it hadn't");
        w.has_read(id, row(2), 3, false);
        assert!(!wake.take(), "but that slot changed another row");
        // Read so long ago that nobody knows what has changed since.
        (4..=4 + RECENT_SLOTS as u64).for_each(|slot| w.deliver(slot, vec![change(9)]));
        w.has_read(id, row(3), 4, false);
        assert!(wake.take());
        w.reset(1_000);
        assert!(wake.take());
        w.has_read(id, row(3), 999, false);
        assert!(wake.take(), "before a snapshot was installed");
    }

    #[test]
    fn reading_again_replaces_what_was_read_unless_a_read_fails() {
        let mut w = Watchers::default();
        let (id, wake) = w.add_reader();
        let told = |w: &mut Watchers, slot, key| {
            w.deliver(slot, vec![change(key)]);
            wake.take()
        };
        w.has_read(id, row(1), 0, false);
        w.begin(id);
        assert!(told(&mut w, 1, 1), "still watched while it reads");
        w.has_read(id, row(2), 2, false);
        w.finish(id);
        assert!(!told(&mut w, 2, 1));
        assert!(told(&mut w, 3, 2));
        w.begin(id);
        w.has_read(id, row(3), 4, true);
        w.finish(id);
        assert!(told(&mut w, 4, 2), "the last good read's");
        assert!(told(&mut w, 5, 3), "and the failed one's");
    }
}
