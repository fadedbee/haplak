//! [`Stale`]: whether what was read is still so.

use crate::database::{Database, Error, Freshness};
use crate::model::{IndexOn, Model};
use crate::pure::watched::Wants;
use crate::reference::Owner;
use crate::tx::{key_range, Tx};
use crate::view::Watchable;
use crate::watch::{Filter, Wake, WatchOf, Watchers};
use std::ops::RangeBounds;
use std::sync::{Arc, Mutex, Weak};

/// Says when something it watches has changed, for whoever then reads it again: a page, or a
/// task that keeps something in step with the database.
///
/// ```ignore
/// let stale = db.stale();
/// stale.watch::<Domain>(..)?;                 // before the first read
/// loop {
///     let domains = db.read_async(Freshness::Local, |tx| tx.all::<Domain>()).await?;
///     serve(domains);
///     stale.changed().await?;                 // an error, once the database has stopped
/// }
/// ```
///
/// However much has changed, and however many times, since [`changed`](Stale::changed) last
/// returned, it returns once more. It gives no rows, so there's nothing to fall behind with: it
/// stays right through a write of any size, and through a snapshot's install. (For the rows
/// themselves, see [`Database::watch`].)
///
/// Or have it watch whatever a read reads, with [`Stale::read`]: then there's nothing to name.
///
/// A clone is of the same watch, which ends when the last goes. It doesn't keep the database
/// open. In an app, a live page has one of its own: see haplak's `ctx.watch`.
#[derive(Clone)]
pub struct Stale(Arc<Inner>);

struct Inner {
    db: Weak<Database>,
    watchers: Arc<Mutex<Watchers>>,
    id: u64,
    wake: Arc<Wake>,
}

impl Drop for Inner {
    fn drop(&mut self) {
        self.lock().remove_reader(self.id);
    }
}

impl Inner {
    fn lock(&self) -> std::sync::MutexGuard<'_, Watchers> {
        self.watchers.lock().unwrap()
    }
}

fn stopped() -> Error {
    Error::Stopped("shut down".into())
}

impl Database {
    /// A [`Stale`] of this database, which watches nothing yet.
    pub fn stale(self: &Arc<Self>) -> Stale {
        let watchers = self.shared().watchers.clone();
        let (id, wake) = watchers.lock().unwrap().add_reader();
        Stale(Arc::new(Inner { db: Arc::downgrade(self), watchers, id, wake }))
    }
}

impl Stale {
    fn db(&self) -> Result<Arc<Database>, Error> {
        self.0.db.upgrade().ok_or_else(stopped)
    }

    fn add(&self, wants: impl Into<Wants>) {
        self.0.lock().watch(self.0.id, wants.into());
    }

    /// Watches the rows of a model whose primary key is in `range` (`..` for all), or the same
    /// rows of a view, with their totals. Make each watch before reading what it's of.
    pub fn watch<W: Watchable>(&self, range: impl RangeBounds<W::Key>) -> Result<(), Error> {
        self.add(<W::Watch as WatchOf>::wants(&*self.db()?, key_range(&range))?);
        Ok(())
    }

    /// Watches the rows whose secondary key `index` is in `range`, before or after a change.
    pub fn watch_by<I: IndexOn>(&self, index: I, range: impl RangeBounds<I::Key>) -> Result<(), Error> {
        self.db()?.known::<I::Model>()?;
        self.add((I::Model::TABLE_ID, Filter::Index(index.name().to_string(), index.entries(key_range(&range)))));
        Ok(())
    }

    /// Watches the rows of `B` that refer to `to` (a row, a `Ref` or an `Id`): those that
    /// [`crate::Tx::belonging_to`] reads.
    pub fn watch_belonging_to<B: Model>(&self, to: &impl Owner) -> Result<(), Error> {
        self.add((B::TABLE_ID, self.db()?.belonging::<B>(to)?));
        Ok(())
    }

    /// Watches the ranges query `q` reads. It doesn't look at the rows, so a change to any in
    /// those ranges counts, whether or not the query's `WHERE` keeps it. For a query with a
    /// `JOIN`, a `GROUP BY` or a `LIMIT`, [`Stale::read`] is nearer.
    pub fn watch_query<M: Model>(&self, q: &crate::Query<M>) -> Result<(), Error> {
        self.db()?.known::<M>()?;
        self.add((M::TABLE_ID, q.watched().filter));
        Ok(())
    }

    /// Waits until something it watches has changed since this last returned. An error once
    /// the database has stopped.
    pub async fn changed(&self) -> Result<(), Error> {
        if self.0.wake.told().await { Ok(()) } else { Err(stopped()) }
    }

    /// Whether something it watches has changed since this, or [`Stale::changed`], last said so,
    /// without waiting.
    pub fn try_changed(&self) -> bool {
        self.0.wake.take()
    }

    /// [`Database::read`], watched: from now on, whatever would change what `f` reads counts as
    /// a change (a row it got, or that wasn't there; a range, as far as the last row it took of
    /// it; a count; a total), in place of what the last such read read. If this one fails, that
    /// counts too.
    ///
    /// What has already changed since it read counts, so there's no gap between reading and
    /// watching. A read of over 1,000 separate things watches the whole of their models.
    pub fn read<T>(&self, freshness: Freshness, f: impl FnOnce(&mut Tx) -> Result<T, Error>) -> Result<T, Error> {
        self.begin();
        let value = self.read_more(freshness, f);
        self.finish();
        value
    }

    /// [`Stale::read`], on tokio's blocking pool.
    pub async fn read_async<T, F>(&self, freshness: Freshness, f: F) -> Result<T, Error>
    where
        F: FnOnce(&mut Tx) -> Result<T, Error> + Send + 'static,
        T: Send + 'static,
    {
        self.begin();
        let value = self.read_more_async(freshness, f).await;
        self.finish();
        value
    }

    /// The reads that follow, until [`Stale::finish`], take the place of those before. (For
    /// haplak's pages, whose `refresh` may make several.)
    #[doc(hidden)]
    pub fn begin(&self) {
        self.0.lock().begin(self.0.id);
    }

    /// See [`Stale::begin`].
    #[doc(hidden)]
    pub fn finish(&self) {
        self.0.lock().finish(self.0.id);
    }

    /// As [`Stale::read`], as well as what was read before.
    #[doc(hidden)]
    pub fn read_more<T>(&self, freshness: Freshness, f: impl FnOnce(&mut Tx) -> Result<T, Error>) -> Result<T, Error> {
        let read = self.db().and_then(|db| db.read_watched(freshness, f));
        let (value, wants, next_slot) = match read {
            Ok((value, wants, next_slot)) => (value, wants, next_slot),
            Err(e) => (Err(e), Wants::default(), u64::MAX),
        };
        self.0.lock().has_read(self.0.id, wants, next_slot, value.is_err());
        value
    }

    /// See [`Stale::read_more`].
    #[doc(hidden)]
    pub async fn read_more_async<T, F>(&self, freshness: Freshness, f: F) -> Result<T, Error>
    where
        F: FnOnce(&mut Tx) -> Result<T, Error> + Send + 'static,
        T: Send + 'static,
    {
        let stale = self.clone();
        tokio::task::spawn_blocking(move || stale.read_more(freshness, f)).await.map_err(|e| Error::Stopped(format!("the read's task failed: {e}")))?
    }
}
