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
//! The simplest way to keep a page up to date is to treat an event as "something you show
//! changed" and read the query again; then nothing can be missed between reading and
//! watching, as long as the watch is made first.

use crate::core::apply::Change;
use crate::core::envelope::{EntryRange, KeyRange, TableId};
use crate::model::{decode, Model};
use crate::Error;
use std::marker::PhantomData;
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
}

impl Filter {
    fn matches(&self, change: &Change) -> bool {
        match self {
            Filter::Rows(range) => range.contains(&change.key),
            Filter::Index(index, range) => {
                let rows = change.old.iter().chain(change.new.iter());
                rows.flat_map(|r| &r.indexes).any(|ik| ik.index == *index && range.contains(&ik.key, &change.key))
            }
        }
    }
}

/// A change, with the slot it was decided in.
#[derive(Clone, Debug)]
pub(crate) struct Changed {
    slot: u64,
    change: Change,
}

struct Watcher {
    model: TableId,
    filter: Filter,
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
        let (tx, rx) = mpsc::channel(WATCH_CAPACITY);
        let lagged = Arc::new(AtomicBool::new(false));
        self.list.push(Watcher { model, filter, tx, lagged: lagged.clone() });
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
            for change in changes.iter().filter(|c| c.model == w.model && w.filter.matches(c)) {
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
    Watch { rx, lagged, told: false, _model: PhantomData }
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
    _model: PhantomData<fn() -> M>,
}

impl<M: Model> Watch<M> {
    fn event(c: Changed) -> Result<Event<M>, Error> {
        let slot = c.slot;
        Ok(match (c.change.old, c.change.new) {
            (None, Some(new)) => Event::Inserted { slot, new: decode(&new.value)? },
            (Some(old), Some(new)) => Event::Updated { slot, old: decode(&old.value)?, new: decode(&new.value)? },
            (Some(old), None) => Event::Deleted { slot, old: decode(&old.value)? },
            (None, None) => unreachable!("a change has a row before or after"),
        })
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
        match self.rx.recv().await {
            Some(c) => Some(Self::event(c)),
            None => self.ended(),
        }
    }

    /// As [`Watch::next`], blocking the thread (not from async code).
    pub fn blocking_next(&mut self) -> Option<Result<Event<M>, Error>> {
        match self.rx.blocking_recv() {
            Some(c) => Some(Self::event(c)),
            None => self.ended(),
        }
    }

    /// The next event if one is waiting, without waiting.
    pub fn try_next(&mut self) -> Option<Result<Event<M>, Error>> {
        match self.rx.try_recv() {
            Ok(c) => Some(Self::event(c)),
            Err(mpsc::error::TryRecvError::Empty) => None,
            Err(mpsc::error::TryRecvError::Disconnected) => self.ended(),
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
