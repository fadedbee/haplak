//! Pages that keep up with the database: `ctx.watch` and `ctx.select`, which have a page's
//! `refresh` run when what it shows may have changed.

use haplak_db::{Database, Error, Freshness, IndexOn, Model, Owner, Query, Stale, ValueQuery, Watchable, __query::Select};
use haplak_view::{Follow, LiveContext, Mailbox, Message, Refusal};
use std::future::Future;
use std::ops::RangeBounds;
use std::sync::Arc;

/// An app's state holds its database: `ctx.watch` and `ctx.select` find it by this.
///
/// ```ignore
/// impl HasDb for App {
///     fn db(&self) -> &Arc<Database> {
///         &self.db
///     }
/// }
/// ```
pub trait HasDb: Send + Sync + 'static {
    fn db(&self) -> &Arc<Database>;
}

/// What [`LiveContext`] gains in an app whose state [has a database](HasDb): watching it. When
/// something a page watches changes, on any node, its `refresh` runs, and what that changes is
/// sent to the browser.
///
/// ```ignore
/// async fn mount(ctx: &mut LiveContext<App>, params: &Params) -> Result<Self, Refusal> {
///     let id = params.value("id").parse().unwrap_or(0);
///     ctx.watch::<Product>(id..=id)?;                 // before reading
///     let product = read(ctx, id).await?;
///     Ok(ProductPage { product })
/// }
///
/// async fn refresh(&mut self, ctx: &mut LiveContext<App>) {
///     if let Ok(product) = read(ctx, self.product.id).await {
///         self.product = product;
///     }
/// }
/// ```
///
/// However much changes, at most one refresh waits, so a page never falls behind. In the first,
/// plain HTTP render nothing is watched, and these do no more than read. A stateful component
/// can watch things too, and has a `refresh` of its own.
///
/// It's in haplak's prelude, so there's no need to name it.
pub trait WatchDb {
    /// Has `refresh` run when a row of `W` (a model, or a view) whose primary key is in `range`
    /// changes, comes or goes: `ctx.watch::<Product>(..)?` for all. Call it before reading them,
    /// and nothing is missed between. It lasts until the page goes, so once in `mount` is enough.
    fn watch<W: Watchable>(&mut self, range: impl RangeBounds<W::Key>) -> Result<(), Refusal>;

    /// As [`watch`](WatchDb::watch), of the rows whose secondary key `index` is in `range`:
    /// `ctx.watch_by(OrderIndex::customer, me..=me)?`.
    fn watch_by<I: IndexOn>(&mut self, index: I, range: impl RangeBounds<I::Key>) -> Result<(), Refusal>;

    /// As [`watch`](WatchDb::watch), of the rows of `B` that refer to `to` (a row, a `Ref` or an
    /// `Id`), which `tx.belonging_to` reads: `ctx.watch_belonging_to::<BasketLine>(&basket)?`.
    fn watch_belonging_to<B: Model>(&mut self, to: &impl Owner) -> Result<(), Refusal>;

    /// As [`watch`](WatchDb::watch), of the rows in the ranges that query `q` reads.
    fn watch_query<M: Model>(&mut self, q: &Query<M>) -> Result<(), Refusal>;

    /// Runs a query, as `tx.select` does, and has `refresh` run when its answer may have
    /// changed: whatever it reads is watched, in every model it joins, and only as far as it
    /// read. So a page that reads this way needs no `ctx.watch`.
    ///
    /// Each `refresh` starts again: only the queries that it runs are watched from then on. So
    /// it must run every one whose answer the page shows.
    fn select<'a, Q>(&'a mut self, q: &Q) -> impl Future<Output = Result<Vec<Q::Out>, Error>> + Send + use<'a, Self, Q>
    where
        Q: Select + Clone + Send + Sync + 'static,
        Q::Out: Send + 'static;

    /// As [`select`](WatchDb::select), the first row only: `tx.select_one`.
    fn select_one<'a, M: Model, R: 'static, Out: Send + 'static, P: 'static>(&'a mut self, q: &Query<M, R, Out, P>) -> impl Future<Output = Result<Option<Out>, Error>> + Send + use<'a, Self, M, R, Out, P>;

    /// As [`select`](WatchDb::select), of a query that gives one value (a `SUM`, with no
    /// `GROUP BY`): `tx.select_value`.
    fn select_value<'a, M: Model, T: Send + 'static>(&'a mut self, q: &ValueQuery<M, T>) -> impl Future<Output = Result<T, Error>> + Send + use<'a, Self, M, T>;
}

impl<S: HasDb> WatchDb for LiveContext<S> {
    fn watch<W: Watchable>(&mut self, range: impl RangeBounds<W::Key>) -> Result<(), Refusal> {
        watched(self, |stale| stale.watch::<W>(range))
    }

    fn watch_by<I: IndexOn>(&mut self, index: I, range: impl RangeBounds<I::Key>) -> Result<(), Refusal> {
        watched(self, |stale| stale.watch_by(index, range))
    }

    fn watch_belonging_to<B: Model>(&mut self, to: &impl Owner) -> Result<(), Refusal> {
        watched(self, |stale| stale.watch_belonging_to::<B>(to))
    }

    fn watch_query<M: Model>(&mut self, q: &Query<M>) -> Result<(), Refusal> {
        watched(self, |stale| stale.watch_query(q))
    }

    fn select<'a, Q>(&'a mut self, q: &Q) -> impl Future<Output = Result<Vec<Q::Out>, Error>> + Send + use<'a, S, Q>
    where
        Q: Select + Clone + Send + Sync + 'static,
        Q::Out: Send + 'static,
    {
        let q = q.clone();
        read(self, Box::new(move |tx| tx.select(&q)))
    }

    fn select_one<'a, M: Model, R: 'static, Out: Send + 'static, P: 'static>(&'a mut self, q: &Query<M, R, Out, P>) -> impl Future<Output = Result<Option<Out>, Error>> + Send + use<'a, S, M, R, Out, P> {
        let q = q.clone();
        read(self, Box::new(move |tx| tx.select_one(&q)))
    }

    fn select_value<'a, M: Model, T: Send + 'static>(&'a mut self, q: &ValueQuery<M, T>) -> impl Future<Output = Result<T, Error>> + Send + use<'a, S, M, T> {
        let q = q.clone();
        read(self, Box::new(move |tx| tx.select_value(&q)))
    }
}

/// What has a page refreshed: a watch of its own, and the task that waits for it.
struct Following {
    stale: Stale,
    task: tokio::task::JoinHandle<()>,
}

impl Following {
    fn new(stale: Stale, mut page: Mailbox) -> Following {
        let waiting = stale.clone();
        let task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    changed = waiting.changed() => {
                        // (An error: the database has stopped.)
                        if changed.is_err() || page.refresh().is_err() {
                            return;
                        }
                    }
                    _ = page.gone() => return,
                }
            }
        });
        Following { stale, task }
    }
}

impl Drop for Following {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Follow for Following {
    fn refreshing(&self) {
        self.stale.begin();
    }

    fn refreshed(&self) {
        self.stale.finish();
    }
}

/// The page's watch: `None` in its plain HTTP render.
fn stale<S: HasDb>(ctx: &mut LiveContext<S>) -> Option<Stale> {
    let state = ctx.state().clone();
    ctx.follow(|page| Following::new(state.db().stale(), page)).map(|f| f.stale.clone())
}

fn watched<S: HasDb>(ctx: &mut LiveContext<S>, watch: impl FnOnce(&Stale) -> Result<(), Error>) -> Result<(), Refusal> {
    let Some(stale) = stale(ctx) else { return Ok(()) };
    watch(&stale).map_err(|e| {
        // The app's mistake (a model its database doesn't have, say), unless it's stopping.
        if !matches!(e, Error::Stopped(_)) {
            eprintln!("{}: can't watch the database: {e}", ctx.url());
        }
        Refusal::unavailable(Message::new("view-error-unavailable"))
    })
}

type Reads<T> = Box<dyn FnOnce(&mut haplak_db::Tx) -> Result<T, Error> + Send>;

/// A read, watched if the page is open.
async fn read<S: HasDb, T: Send + 'static>(ctx: &mut LiveContext<S>, f: Reads<T>) -> Result<T, Error> {
    match stale(ctx) {
        Some(stale) => stale.read_more_async(Freshness::Local, f).await,
        None => {
            let db = ctx.state().db().clone();
            db.read_async(Freshness::Local, f).await
        }
    }
}
