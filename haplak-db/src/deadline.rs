//! Running deadlines: [`Database::on_deadline`] gives what to do once a `#[deadline]` field's
//! time has passed, and one thread per database runs it, as an ordinary transaction, on one
//! node (see [`crate::core::deadline`] for which, and what if that one dies).
//!
//! A deadline is due once the cluster's *agreed time* has reached it: everything agreed before
//! then has been applied here, and nothing later can be written before it. While the cluster
//! is idle that is a second or two after the deadline.

use crate::applier::Shared;
use crate::core::deadline::{turn, Due};
use crate::core::envelope::{IndexKey, TableId};
use crate::core::key::{decode_key, Key, ToKey};
use crate::core::store::Snapshot;
use crate::core::time::ClusterTime;
use crate::database::Database;
use crate::model::{decode, Index, Model};
use crate::tx::Tx;
use crate::Error;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Due rows read at a time, besides those already waiting.
const BATCH: usize = 100;
/// With rows waiting, how often to look whether the nodes before this one are still there.
const LOOK_EVERY: Duration = Duration::from_secs(1);
/// At most one look at the indexes in this long, however fast agreed time moves.
const GAP: Duration = Duration::from_millis(50);

/// A handler, with its model's type gone: runs the row under a key, at a time.
type Run = Box<dyn Fn(&Database, &Key, ClusterTime) -> Result<(), Error> + Send + Sync>;

struct Handler {
    model: TableId,
    model_name: &'static str,
    index: &'static str,
    run: Run,
    due: Mutex<Due>,
}

/// A deadline whose handler has failed on this node, and is to be tried again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FailingDeadline {
    pub model: String,
    /// The `#[deadline]` field.
    pub field: String,
    /// The row's primary key, as JSON.
    pub key: String,
    /// How often it has failed here.
    pub attempts: u32,
    /// What the last failure said.
    pub error: String,
}

/// A database's deadlines.
#[derive(Default)]
pub(crate) struct Deadlines {
    handlers: Mutex<Vec<Arc<Handler>>>,
    thread: Mutex<Option<JoinHandle<()>>>,
    stop: Arc<AtomicBool>,
    /// How many hold them back (see [`Database::hold_deadlines`]).
    held: Arc<AtomicUsize>,
}

impl Deadlines {
    /// Stops the thread, and lets go of the handlers (which may hold the database).
    pub fn stop(&self, shared: &Shared) {
        {
            // Under the lock, so that the thread can't miss it.
            let _st = shared.state.lock().unwrap();
            self.stop.store(true, Ordering::SeqCst);
            shared.changed.notify_all();
        }
        let thread = self.thread.lock().unwrap().take();
        // The thread itself may be dropping the last handle to the database.
        if let Some(t) = thread.filter(|t| t.thread().id() != std::thread::current().id()) {
            let _ = t.join();
        }
        let handlers = std::mem::take(&mut *self.handlers.lock().unwrap());
        drop(handlers);
    }
}

/// Holds this node's deadlines back while it lives (see [`Database::hold_deadlines`]).
#[doc(hidden)]
pub struct Held(Arc<AtomicUsize>);

impl Drop for Held {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Whether a row's entry in `index` is at or before `now`.
fn is_due(entries: &[IndexKey], index: &str, now: ClusterTime) -> bool {
    let now = now.to_key();
    entries.iter().any(|e| e.index == index && e.key <= now)
}

/// The transaction that runs one deadline: nothing, if the row has gone, or is no longer due.
fn run_one<M: Model>(db: &Database, index: &str, key: &Key, now: ClusterTime, handler: &impl Fn(&mut Tx, M, ClusterTime) -> Result<(), Error>) -> Result<(), Error> {
    db.write(|tx| {
        let Some(row) = tx.raw(M::TABLE_ID, key).filter(|r| is_due(&r.indexes, index, now)) else { return Ok(()) };
        handler(tx, decode::<M>(&row.value)?, now)?;
        if tx.raw(M::TABLE_ID, key).is_some_and(|r| is_due(&r.indexes, index, now)) {
            return Err(Error::Invalid(format!(
                "the handler left {}'s {index} due, so it would run for ever: it must delete the row, or set {index} later than the time it was given (or to None)",
                M::NAME
            )));
        }
        Ok(())
    })?;
    Ok(())
}

impl Database {
    /// Gives what to do once `#[deadline]` field `index` of a row has passed. `handler` gets
    /// the row, and the time now (never before the deadline), in a transaction that commits
    /// on one node, once:
    ///
    /// ```ignore
    /// #[haplak::model(table_id = 4, version = 1)]
    /// struct Basket {
    ///     #[primary_key]
    ///     id: String,
    ///     #[deadline]
    ///     empty_at: ClusterTime,
    /// }
    /// db.on_deadline(BasketIndex::empty_at, |tx, basket: Basket, _now| {
    ///     tx.delete::<Basket, _>(&basket.id)?;
    ///     Ok(())
    /// })?;
    /// ```
    ///
    /// - It must delete the row, or set the field later than `now` (or to `None`): otherwise
    ///   its transaction is refused, as it would run for ever.
    /// - As any transaction's closure, it may run more than once before it commits, so it has
    ///   no effects but the database's. (Email is queued in the database.)
    /// - Changing the field moves the deadline, and deleting the row cancels it.
    /// - If it fails, it is tried again, a second later, then two, and so on up to an hour
    ///   ([`Database::failing_deadlines`]). Other rows don't wait for it.
    /// - Any node may run it. If that node dies, another does. While most are down, deadlines
    ///   wait; afterwards each row's is run once, however late.
    ///
    /// Every node gives the same handlers as it starts. An error if `index` isn't a
    /// `#[deadline]`, already has a handler, or the cluster has `timing.floor_margin_ms` at 0
    /// (agreed time then stands still while nothing is written, so a deadline could wait for
    /// ever).
    pub fn on_deadline<M: Model>(
        self: &Arc<Self>,
        index: Index<M, ClusterTime>,
        handler: impl Fn(&mut Tx, M, ClusterTime) -> Result<(), Error> + Send + Sync + 'static,
    ) -> Result<(), Error> {
        let (name, refuse) = (index.name(), |why: &str| Err(Error::Invalid(format!("on_deadline({}Index::{}): {why}", M::NAME, index.name()))));
        if !self.schema().models.contains_key(&M::TABLE_ID) {
            return Err(Error::UnknownModel { model: M::NAME.to_string() });
        }
        if !M::deadlines().contains(&name) {
            return refuse("the field isn't marked #[deadline]");
        }
        if !self.node().status().agreed_time_while_idle() {
            return refuse("deadlines need agreed time to move while the cluster is idle: set the node's timing.floor_margin_ms above 0");
        }
        let d = self.deadlines();
        let mut handlers = d.handlers.lock().unwrap();
        if handlers.iter().any(|h| h.model == M::TABLE_ID && h.index == name) {
            return refuse("it has a handler already");
        }
        handlers.push(Arc::new(Handler {
            model: M::TABLE_ID,
            model_name: M::NAME,
            index: name,
            run: Box::new(move |db, key, now| run_one::<M>(db, name, key, now, &handler)),
            due: Mutex::default(),
        }));
        let mut thread = d.thread.lock().unwrap();
        if thread.is_none() && !d.stop.load(Ordering::SeqCst) {
            let runner = Runner { db: Arc::downgrade(self), shared: self.shared().clone(), stop: d.stop.clone() };
            *thread = Some(std::thread::Builder::new().name("haplak-db deadlines".into()).spawn(move || runner.run()).map_err(|e| Error::Storage(e.to_string()))?);
        }
        Ok(())
    }

    /// The `#[deadline]`s no handler was given for, as `Basket.empty_at`: an app with any
    /// refuses to start.
    pub fn unhandled_deadlines(&self) -> Vec<String> {
        let handlers = self.deadlines().handlers.lock().unwrap();
        let handled = |model: TableId, index: &str| handlers.iter().any(|h| h.model == model && h.index == index);
        self.models().codecs().flat_map(|c| c.deadlines.iter().filter(move |i| !handled(c.id, i)).map(move |i| format!("{}.{i}", c.name))).collect()
    }

    /// The deadlines whose handlers have failed on this node, and are to be tried again.
    pub fn failing_deadlines(&self) -> Vec<FailingDeadline> {
        let handlers = self.deadlines().handlers.lock().unwrap().clone();
        let mut out = Vec::new();
        for h in handlers {
            for (key, w) in h.due.lock().unwrap().failing() {
                out.push(FailingDeadline { model: h.model_name.into(), field: h.index.into(), key: self.key_text(h.model, key), attempts: w.attempts, error: w.error.clone() });
            }
        }
        out
    }

    /// A row's primary key, for people.
    fn key_text(&self, model: TableId, key: &Key) -> String {
        let shape = self.models().codec(model).and_then(|c| c.fields.primary()).map(|f| f.shape.clone());
        shape.and_then(|s| decode_key(key, &s).ok()).map_or_else(|| key.to_hex(), |json| json.to_string())
    }

    /// Holds this node's deadlines back until what it returns is dropped: for an import, whose
    /// rows arrive a batch at a time, so that a handler never sees half of them.
    #[doc(hidden)]
    pub fn hold_deadlines(&self) -> Held {
        let held = self.deadlines().held.clone();
        held.fetch_add(1, Ordering::SeqCst);
        Held(held)
    }

    /// One look at one handler's index: the rows due at `agreed`, of which those whose turn
    /// it is are run. `Ok(true)`: there may be more. An error: nothing can be decided now.
    fn pass(&self, h: &Handler, agreed: ClusterTime, stop: &AtomicBool, ms: &impl Fn() -> u64, turn: &impl Fn(&Key) -> u64) -> Result<bool, Error> {
        let (ready, all) = {
            let snap = self.snapshot()?;
            if snap.schema().models.get(&h.model).is_none_or(|d| d.migrating()) {
                return Ok(false); // its rows, or its index, aren't all there yet
            }
            let mut due = h.due.lock().unwrap();
            let limit = due.len() + BATCH;
            let entries = snap.index_scan_first(h.model, h.index, &crate::tx::key_range(&..=agreed).into(), limit);
            if let Some(e) = snap.error() {
                return Err(Error::Storage(e));
            }
            let all = entries.len() < limit;
            due.seen(&entries, all, ms());
            (due.ready(ms(), turn), all)
        };
        let ran = !ready.is_empty();
        for key in ready {
            if stop.load(Ordering::SeqCst) || self.deadlines().held.load(Ordering::SeqCst) > 0 {
                return Ok(false);
            }
            let now = self.now().max(agreed);
            let result = catch_unwind(AssertUnwindSafe(|| (h.run)(self, &key, now))).unwrap_or_else(|_| Err(Error::Invalid("the handler panicked".into())));
            let mut due = h.due.lock().unwrap();
            match result {
                Ok(()) => due.done(&key),
                Err(Error::Conflict { .. }) => due.undecided(&key, ms()),
                Err(e @ (Error::OutcomeUnknown { .. } | Error::Node(_) | Error::Stopped(_) | Error::Storage(_))) => {
                    due.undecided(&key, ms());
                    return Err(e);
                }
                Err(e) => {
                    let attempts = due.failed(&key, e.to_string(), ms());
                    drop(due);
                    if attempts == 1 {
                        eprintln!("n{}: the deadline {}.{} of row {} failed, and will be tried again: {e}", self.node().id(), h.model_name, h.index, self.key_text(h.model, &key));
                    }
                }
            }
        }
        Ok(ran && !all)
    }

    /// For tests: runs every deadline due by `now`, whoever's turn it is, until none is left,
    /// and says how many it ran. The first failure is returned.
    #[cfg(feature = "testing")]
    pub(crate) fn run_deadlines(&self, now: ClusterTime) -> Result<usize, Error> {
        self.catch_up(crate::Freshness::Latest)?;
        let mut ran = 0;
        loop {
            let before = ran;
            let handlers = self.deadlines().handlers.lock().unwrap().clone();
            for h in handlers {
                for (_, key) in self.snapshot()?.index_scan(h.model, h.index, &crate::tx::key_range(&..=now)) {
                    (h.run)(self, &key, now)?;
                    ran += 1;
                }
            }
            if ran == before {
                return Ok(ran);
            }
        }
    }
}

/// For tests: runs every deadline due by `now`, without waiting for it, and says how many:
///
/// ```ignore
/// haplak::testing::run_deadlines(&db, db.now() + Duration::from_secs(3600))?;
/// ```
#[cfg(feature = "testing")]
pub fn run_deadlines(db: &Database, now: ClusterTime) -> Result<usize, Error> {
    db.run_deadlines(now)
}

/// The thread: it holds the database only while it looks, so that dropping the last handle
/// still stops everything.
struct Runner {
    db: Weak<Database>,
    shared: Arc<Shared>,
    stop: Arc<AtomicBool>,
}

impl Runner {
    fn run(self) {
        let start = Instant::now();
        let ms = || start.elapsed().as_millis() as u64;
        let mut seen = None; // the agreed time last looked at
        let mut wait = Duration::ZERO;
        loop {
            let looked = Instant::now();
            let agreed = {
                let mut st = self.shared.state.lock().unwrap();
                loop {
                    if self.stop.load(Ordering::SeqCst) || st.stopped {
                        return;
                    }
                    let moved = seen != Some(st.agreed_ms);
                    let until = if moved { wait.min(GAP) } else { wait };
                    let left = until.saturating_sub(looked.elapsed());
                    if left.is_zero() {
                        break;
                    }
                    st = self.shared.changed.wait_timeout(st, left).unwrap().0;
                }
                seen = Some(st.agreed_ms);
                ClusterTime::from_unix_ms(st.agreed_ms)
            };
            let Some(db) = self.db.upgrade() else { return };
            wait = LOOK_EVERY;
            if agreed.unix_ms() == 0 || db.deadlines().held.load(Ordering::SeqCst) > 0 {
                continue;
            }
            let status = db.node().status().snapshot();
            if !status.quorum() {
                continue; // nothing can commit
            }
            let functioning: Vec<u16> = status.nodes.iter().filter(|n| n.functioning).map(|n| n.id).collect();
            let handlers = db.deadlines().handlers.lock().unwrap().clone();
            for h in handlers {
                let turn = |row: &Key| turn(h.model, row, &functioning, status.id);
                match db.pass(&h, agreed, &self.stop, &ms, &turn) {
                    Ok(true) => wait = Duration::ZERO,
                    Ok(false) => {
                        if let Some(at) = h.due.lock().unwrap().next(turn) {
                            wait = wait.min(Duration::from_millis(at.saturating_sub(ms())));
                        }
                    }
                    Err(_) => break,
                }
            }
        }
    }
}
