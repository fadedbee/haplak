//! Queries: what `query!` makes, and [`Tx::select`], [`Tx::select_one`] and
//! [`Tx::select_count`] run.
//!
//! `query!` parses and plans its query when the crate compiles, and expands to a [`Query`]:
//! where to read (a range of the primary key or of an index, or one look-up for each value of
//! an `IN`), a filter over the rows read, an order to sort them in, a limit, and what to make
//! of each row. Each read is the one the [`Tx`] method it stands for makes, so a query
//! conflicts as those calls do.

use crate::pure::envelope::{EntryRange, IndexKey, KeyRange, EDGE_LIMIT};
use crate::pure::key::{Key, ToKey};
use crate::model::Model;
use crate::tx::{key_range, Tx};
use crate::watch::{Filter, Watched};
use crate::Error;
use std::cmp::Ordering;
use std::ops::Bound;
use std::sync::Arc;

mod aggregate;
pub use aggregate::{GroupQuery, ValueQuery};

type Where<M> = Arc<dyn Fn(&M) -> bool + Send + Sync>;
type Join<M, R> = Arc<dyn Fn(&mut Tx<'_>, M) -> Result<Vec<R>, Error> + Send + Sync>;
type Base<M, R> = Arc<dyn for<'a> Fn(&'a R) -> &'a M + Send + Sync>;
type Keys<R> = Arc<dyn Fn(&R) -> Vec<Key> + Send + Sync>;
type Sort<R> = Arc<dyn Fn(&R, &R) -> Ordering + Send + Sync>;
type Counter = Arc<dyn Fn(&mut Tx<'_>) -> Result<usize, Error> + Send + Sync>;
type Project<R, Out> = Arc<dyn Fn(R) -> Out + Send + Sync>;
type AsRow<R, Out> = Arc<dyn for<'a> Fn(&'a Out) -> &'a R + Send + Sync>;
type PositionOf<R, Out> = Arc<dyn Fn(&Out) -> Position<R> + Send + Sync>;
/// How a row compares with a position, by the query's `ORDER BY`.
#[doc(hidden)]
pub type Against<R> = Box<dyn Fn(&R) -> Ordering + Send + Sync>;

/// Where a row a query gave is, for [`Query::after`]: each model's primary key, the read row's
/// keys in the indexes read, and (for a query that sorts in memory) how a row compares with it.
#[doc(hidden)]
pub struct Position<R> {
    pub keys: Vec<Key>,
    pub index_keys: Vec<IndexKey>,
    pub cmp: Option<Against<R>>,
}

/// A query of model `M`'s rows, giving rows `R` (an `M`, or with a `JOIN`, a tuple of the
/// models joined: `(Order, Customer)`), or what it makes of them, `Out` (a field's values,
/// tuples of fields, or a struct of the app's own, by `INTO`). Made by `query!`, and run by
/// [`Tx::select`], [`Tx::select_one`] and [`Tx::select_count`]. It holds the values the query
/// was given, so it can be kept and run again, refined with [`Query::filter`] and
/// [`Query::limit`], and paged with [`Query::after`].
///
/// `P` says whether it can be paged from the rows it gives: whole rows can, and so can a
/// `SELECT` of fields that holds where each row is (the fields of its `ORDER BY`, or of the
/// index it reads, and each model's primary key). For one that doesn't, `P` is a type
/// `query!` names after the fields to add, which [`Query::after`]'s error shows.
pub struct Query<M, R = M, Out = R, P = hidden::Whole> {
    sources: Vec<Source>,
    desc: bool,
    /// The `WHERE`'s terms on `M`'s fields: checked on each row read, before it is joined.
    base_filter: Option<Where<M>>,
    /// Each row read, joined (itself, with no `JOIN`).
    join: Join<M, R>,
    joined: bool,
    base: Base<M, R>,
    /// The primary key of each model in a row, `M`'s first: what orders rows that sort alike.
    keys: Keys<R>,
    filter: Option<Where<R>>,
    sort: Option<Sort<R>>,
    limit: Option<usize>,
    count: Option<Counter>,
    project: Project<R, Out>,
    /// For whole rows: the row itself.
    as_row: Option<AsRow<R, Out>>,
    /// For a `SELECT` of fields that holds it: where a row is.
    position: Option<PositionOf<R, Out>>,
    explain: &'static str,
    _paged: std::marker::PhantomData<fn() -> P>,
}

impl<M, R, Out, P> Clone for Query<M, R, Out, P> {
    fn clone(&self) -> Self {
        Query {
            sources: self.sources.clone(),
            desc: self.desc,
            base_filter: self.base_filter.clone(),
            join: self.join.clone(),
            joined: self.joined,
            base: self.base.clone(),
            keys: self.keys.clone(),
            filter: self.filter.clone(),
            sort: self.sort.clone(),
            limit: self.limit,
            count: self.count.clone(),
            project: self.project.clone(),
            as_row: self.as_row.clone(),
            position: self.position.clone(),
            explain: self.explain,
            _paged: std::marker::PhantomData,
        }
    }
}

impl<M, R, Out, P> std::fmt::Debug for Query<M, R, Out, P> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Query").field("plan", &self.explain).field("limit", &self.limit).finish_non_exhaustive()
    }
}

impl<M: Model> Query<M, M, M> {
    #[doc(hidden)]
    pub fn __new(explain: &'static str, sources: Vec<Source>, desc: bool) -> Self {
        Query {
            sources,
            desc,
            base_filter: None,
            join: Arc::new(|_, m| Ok(vec![m])),
            joined: false,
            base: Arc::new(|m| m),
            keys: Arc::new(|m: &M| vec![m.primary_key().to_key()]),
            filter: None,
            sort: None,
            limit: None,
            count: None,
            project: Arc::new(|m| m),
            as_row: Some(Arc::new(|m| m)),
            position: None,
            explain,
            _paged: std::marker::PhantomData,
        }
    }

    /// Each row read, joined to rows of other models: `join` gives them, `base` finds the row
    /// read in a joined row, and `keys` gives each of its models' primary keys. Called before
    /// any filter, sort or projection but `__where`.
    #[doc(hidden)]
    pub fn __join<R: 'static>(
        self,
        join: impl Fn(&mut Tx<'_>, M) -> Result<Vec<R>, Error> + Send + Sync + 'static,
        base: impl for<'a> Fn(&'a R) -> &'a M + Send + Sync + 'static,
        keys: impl Fn(&R) -> Vec<Key> + Send + Sync + 'static,
    ) -> Query<M, R, R> {
        Query {
            sources: self.sources,
            desc: self.desc,
            base_filter: self.base_filter,
            join: Arc::new(join),
            joined: true,
            base: Arc::new(base),
            keys: Arc::new(keys),
            filter: None,
            sort: None,
            limit: self.limit,
            count: None,
            project: Arc::new(|r| r),
            as_row: Some(Arc::new(|r| r)),
            position: None,
            explain: self.explain,
            _paged: std::marker::PhantomData,
        }
    }
}

impl<M: Model> Query<M, M, M> {
    /// Each row read, made into view `V` of it, its totals read as [`Tx::view`] reads them: one
    /// for each row, so a `LIMIT` with nothing left to filter still reads no more than it needs.
    /// Called before any filter, sort or projection but `__where`.
    #[doc(hidden)]
    pub fn __view<V: crate::View<Of = M> + 'static>(self) -> Query<M, V, V> {
        let joined = self.__join(|tx, m| Ok(vec![V::of(tx, m)?]), V::row, |v: &V| vec![v.row().primary_key().to_key()]);
        Query { joined: false, ..joined }
    }

    /// What a watch of it wants: rows in its ranges that pass its filters.
    pub(crate) fn watched(&self) -> Watched<M> {
        let filter = Filter::Any(
            self.sources
                .iter()
                .map(|s| match s {
                    Source::Get(k) => Filter::Rows(KeyRange::only(k)),
                    Source::Keys { range, .. } => Filter::Rows(range.clone()),
                    Source::Index { name, entries } => Filter::Index(name.to_string(), entries.clone()),
                })
                .collect(),
        );
        let (base, rows) = (self.base_filter.clone(), self.filter.clone());
        Watched { filter, keep: Arc::new(move |m| base.as_ref().is_none_or(|f| f(m)) && rows.as_ref().is_none_or(|f| f(m))) }
    }
}

impl<M: Model, R: 'static, Out, P> Query<M, R, Out, P> {
    /// Only the rows `keep` keeps, as well as those the query's `WHERE` does. It is checked on
    /// each row (each joined row, with a `JOIN`), so it never changes what is read, unlike a
    /// `WHERE` term on a key.
    pub fn filter(mut self, keep: impl Fn(&R) -> bool + Send + Sync + 'static) -> Self {
        self.filter = Some(match self.filter.take() {
            Some(before) => Arc::new(move |r| before(r) && keep(r)),
            None => Arc::new(keep),
        });
        // A count of the rows is no longer a number the database keeps.
        self.count = None;
        self
    }

    /// At most `n` rows, in place of the query's `LIMIT`, if it has one.
    pub fn limit(mut self, n: usize) -> Self {
        self.limit = Some(n);
        self
    }

    /// Only the rows that come after `last` (in the query's order): the next page, given the
    /// last row of this one. `tx.select(&q.clone().after(&page.last().unwrap()))` is the page
    /// after `page`, with no row repeated or missed, even among rows that sort alike (they are
    /// in primary-key order). Unlike an `OFFSET`, it reads no rows to skip them: the reads
    /// start after `last` (with a `JOIN`, at the row `last` was joined from), unless the query
    /// sorts in memory, which reads its rows and keeps those after it. `last` needn't still be
    /// there, or be as it was.
    ///
    /// `last` is a row the query gave: a whole row, or, for a `SELECT` of fields, those fields
    /// (which must then include the `ORDER BY`'s, or the index's it reads, and each model's
    /// primary key, or this is a compile error naming the fields to add).
    pub fn after(self, last: &Out) -> Self
    where
        P: hidden::Pages,
        R: Clone + Send + Sync + 'static,
    {
        let at = match (&self.as_row, &self.position) {
            (Some(as_row), _) => {
                let last = as_row(last);
                let base = (self.base)(last);
                let cmp = self.sort.clone().map(|sort| {
                    let last = last.clone();
                    Box::new(move |r: &R| sort(r, &last)) as Against<R>
                });
                Position { keys: (self.keys)(last), index_keys: base.index_keys(), cmp }
            }
            (None, Some(position)) => position(last),
            (None, None) => unreachable!("`P: Pages` is a query whose rows say where they are"),
        };
        self.after_position(at)
    }

    fn after_position(mut self, at: Position<R>) -> Self
    where
        R: Send + Sync + 'static,
    {
        let Position { keys: last_keys, index_keys, cmp } = at;
        let keys = self.keys.clone();
        match (self.sort.is_some(), cmp) {
            (true, Some(cmp)) => {
                self = self.filter(move |r| cmp(r).then_with(|| keys(r).cmp(&last_keys)) == Ordering::Greater);
            }
            _ => {
                let Some(pk) = last_keys.first().cloned() else { return self };
                let (desc, joined) = (self.desc, self.joined);
                // A joined row read may give several rows: start at it, and skip those of its
                // rows up to `last` (they are in order of their keys).
                self.sources = self.sources.into_iter().filter_map(|s| s.after_row(&pk, &index_keys, desc, joined)).collect();
                if joined {
                    self = self.filter(move |r| {
                        let k = keys(r);
                        k[0] != last_keys[0] || k > last_keys
                    });
                }
                self.count = None;
            }
        }
        self
    }

    /// How it reads, as text: `index stock <= {low}; filter NOT discontinued`.
    pub fn explain(&self) -> &str {
        self.explain
    }

    #[doc(hidden)]
    pub fn __where(mut self, keep: impl Fn(&M) -> bool + Send + Sync + 'static) -> Self {
        self.base_filter = Some(match self.base_filter.take() {
            Some(before) => Arc::new(move |m| before(m) && keep(m)),
            None => Arc::new(keep),
        });
        self.count = None;
        self
    }

    #[doc(hidden)]
    pub fn __sort(mut self, order: impl Fn(&R, &R) -> Ordering + Send + Sync + 'static) -> Self {
        self.sort = Some(Arc::new(order));
        self
    }

    #[doc(hidden)]
    pub fn __count(mut self, count: impl Fn(&mut Tx<'_>) -> Result<usize, Error> + Send + Sync + 'static) -> Self {
        self.count = Some(Arc::new(count));
        self
    }

    /// What each row is made into, by a `SELECT` of fields that holds where each row is:
    /// `position` finds that from what a row is made into.
    #[doc(hidden)]
    pub fn __project_paged<O>(self, project: impl Fn(R) -> O + Send + Sync + 'static, position: impl Fn(&O) -> Position<R> + Send + Sync + 'static) -> Query<M, R, O, hidden::Selected> {
        self.projected(Arc::new(project), Some(Arc::new(position)))
    }

    /// What each row is made into, by a `SELECT` of fields that doesn't say where a row is:
    /// `Q` is a type named after the fields it lacks.
    #[doc(hidden)]
    pub fn __project<O, Q>(self, project: impl Fn(R) -> O + Send + Sync + 'static) -> Query<M, R, O, Q> {
        self.projected(Arc::new(project), None)
    }

    fn projected<O, Q>(self, project: Project<R, O>, position: Option<PositionOf<R, O>>) -> Query<M, R, O, Q> {
        Query {
            sources: self.sources,
            desc: self.desc,
            base_filter: self.base_filter,
            join: self.join,
            joined: self.joined,
            base: self.base,
            keys: self.keys,
            filter: self.filter,
            sort: self.sort,
            limit: self.limit,
            count: self.count,
            project,
            as_row: None,
            position,
            explain: self.explain,
            _paged: std::marker::PhantomData,
        }
    }

    /// Row `m`, read: its joined rows that pass the filters, added to `out`.
    fn take(&self, tx: &mut Tx<'_>, m: M, out: &mut Vec<R>) -> Result<(), Error> {
        if self.base_filter.as_ref().is_none_or(|f| f(&m)) {
            out.extend((self.join)(tx, m)?.into_iter().filter(|r| self.filter.as_ref().is_none_or(|f| f(r))));
        }
        Ok(())
    }

    /// The rows it gives, at most `limit` of them.
    fn rows(&self, tx: &mut Tx<'_>, limit: Option<usize>) -> Result<Vec<R>, Error> {
        let mut out = Vec::new();
        if limit == Some(0) {
            return Ok(out);
        }
        // Read last first, the sources too (one for each value of an `IN`).
        let desc = self.desc && self.sort.is_none();
        let sources: Vec<&Source> = if desc { self.sources.iter().rev().collect() } else { self.sources.iter().collect() };
        // Whether a row read may give other than one row: then a page of `limit` rows could
        // give too few, so pages are read until enough pass.
        let uneven = self.base_filter.is_some() || self.filter.is_some() || self.joined;
        match (limit, &self.sort) {
            // Streamed: read no more than it needs.
            (Some(n), None) => {
                for source in sources {
                    let mut source = source.clone();
                    loop {
                        let want = if uneven { EDGE_LIMIT } else { n - out.len() };
                        let page = tx.page_unwatched::<M>(&source, desc, want)?;
                        let next = if page.len() == want { page.last().and_then(|(k, p, _)| source.rest(k, p, desc)) } else { None };
                        let (mut used, mut last) = (0, None);
                        for (key, primary, m) in page {
                            self.take(tx, m, &mut out)?;
                            (used, last) = (used + 1, Some((key, primary)));
                            if out.len() >= n {
                                tx.page_used::<M>(&source, desc, used, used, last.as_ref().map(|(k, p)| (k, p)));
                                out.truncate(n);
                                return Ok(out);
                            }
                        }
                        tx.page_used::<M>(&source, desc, want, used, last.as_ref().map(|(k, p)| (k, p)));
                        match next {
                            Some(rest) => source = rest,
                            None => break,
                        }
                    }
                }
            }
            _ => {
                for source in sources {
                    for (_, _, m) in tx.page::<M>(source, desc, usize::MAX)? {
                        self.take(tx, m, &mut out)?;
                    }
                }
                // Rows that sort alike are in order of their keys, so a page ends at one row.
                if let Some(sort) = &self.sort {
                    out.sort_by_cached_key(|r| (self.keys)(r));
                    out.sort_by(|a, b| sort(a, b));
                }
                if let Some(n) = limit {
                    out.truncate(n);
                }
            }
        }
        Ok(out)
    }
}

impl<M: Model, R: 'static, Out, P> hidden::Select for Query<M, R, Out, P> {
    type Out = Out;

    fn __select(&self, tx: &mut Tx<'_>) -> Result<Vec<Out>, Error> {
        Ok(self.rows(tx, self.limit)?.into_iter().map(|r| (self.project)(r)).collect())
    }
}

impl<M, R, Out, P> hidden::Sealed for Query<M, R, Out, P> {}

impl Tx<'_> {
    /// What query `q` gives: rows, or what it makes of them, in the order its `ORDER BY` says
    /// (or, without one, the order of the key it reads); or, for a [`GroupQuery`], its groups.
    pub fn select<Q: hidden::Select>(&mut self, q: &Q) -> Result<Vec<Q::Out>, Error> {
        q.__select(self)
    }

    /// The one row query `q` gives, or `None`. If it gives more than one, it fails with
    /// [`Error::Invalid`]: for "this or nothing" reads, such as by a unique field.
    pub fn select_one<M: Model, R: 'static, Out, P>(&mut self, q: &Query<M, R, Out, P>) -> Result<Option<Out>, Error> {
        let mut rows = q.rows(self, Some(q.limit.unwrap_or(2).min(2)))?;
        if rows.len() > 1 {
            return Err(Error::Invalid(format!("select_one found more than one {} for {}", M::NAME, q.explain)));
        }
        Ok(rows.pop().map(|r| (q.project)(r)))
    }

    /// How many rows query `q` gives. With no filter or join, over the whole model or one key
    /// of an index, that is a number the database keeps ([`Tx::count`], [`Tx::count_by`]), and
    /// no row is read; otherwise the rows are read and counted.
    pub fn select_count<M: Model, R: 'static, Out, P>(&mut self, q: &Query<M, R, Out, P>) -> Result<usize, Error> {
        if let Some(count) = &q.count {
            let n = count(self)?;
            return Ok(q.limit.map_or(n, |l| n.min(l)));
        }
        Ok(q.rows(self, q.limit)?.len())
    }
}

/// Where a query reads: what one [`Tx`] call reads.
#[doc(hidden)]
#[derive(Clone, Debug)]
pub enum Source {
    /// One row, by primary key, as [`Tx::get`] reads it.
    Get(Key),
    /// A range of primary keys, as [`Tx::first_n`] and [`Tx::last_n`] read it; or, if
    /// `leading`, one within the keys that share their first fields (a basket's lines), read
    /// as [`Tx::belonging_to`] reads them: it conflicts with a change to those rows, not to
    /// others of the model.
    Keys { range: KeyRange, leading: bool },
    /// A range of an index, as [`Tx::first_n_by`], [`Tx::last_n_by`] and [`Tx::all_by`] read it.
    Index { name: &'static str, entries: EntryRange },
}

impl Source {
    /// The row with primary key `key`.
    pub fn get<M: Model>(key: &M::Key) -> Source {
        Source::Get(key.to_key())
    }

    /// The rows whose primary keys are in a range.
    pub fn keys<M: Model>(range: (Bound<M::Key>, Bound<M::Key>)) -> Source {
        Source::Keys { range: key_range(&range), leading: false }
    }

    /// The rows whose primary keys (of several fields) start with `prefix`, and go on as
    /// [`Source::index`]'s do.
    pub fn primary(prefix: Vec<u8>, next: Option<(Bound<Key>, Bound<Key>)>, whole: bool, last: bool) -> Source {
        let leading = !prefix.is_empty();
        if whole { Source::Get(Key(prefix)) } else { Source::Keys { range: index_keys(prefix, next, whole, last), leading } }
    }

    /// The entries of index `name` whose keys start with `prefix` (the keys of its first fields,
    /// one after another), and go on with a key in `next` (the next field's bounds). `whole`:
    /// the prefix is a whole key (every field is fixed); `last`: the next field is its last.
    /// The ranges are those [`crate::Index::only`], [`crate::Index`] and `starting` make, so
    /// the reads are those of the calls the query stands for.
    pub fn index(name: &'static str, prefix: Vec<u8>, next: Option<(Bound<Key>, Bound<Key>)>, whole: bool, last: bool) -> Source {
        Source::Index { name, entries: index_keys(prefix, next, whole, last).into() }
    }

    /// What is left after row `pk` (with index entries `keys`), read in the order `desc` says
    /// (from it, if `with`): none, for a look-up of a row before it. An index the row has no
    /// entry in (as a row the query couldn't give) is left as it is.
    fn after_row(self, pk: &Key, keys: &[IndexKey], desc: bool, with: bool) -> Option<Source> {
        match self {
            Source::Get(k) => {
                let keep = match (desc, with) {
                    (false, false) => k > *pk,
                    (false, true) => k >= *pk,
                    (true, false) => k < *pk,
                    (true, true) => k <= *pk,
                };
                keep.then_some(Source::Get(k))
            }
            Source::Index { name, ref entries } => match keys.iter().find(|k| k.index == name) {
                Some(k) => {
                    let entries = match (desc, with) {
                        (false, false) => entries.after_entry(&k.key, pk),
                        (false, true) => entries.from_entry(&k.key, pk),
                        (true, false) => entries.before_entry(&k.key, pk),
                        (true, true) => entries.through_entry(&k.key, pk),
                    };
                    Some(Source::Index { name, entries })
                }
                None => Some(self),
            },
            Source::Keys { range: r, leading } => {
                let range = match (desc, with) {
                    (false, false) => r.after_key(pk),
                    (false, true) => r.from_key(pk),
                    (true, false) => r.before_key(pk),
                    (true, true) => r.through_key(pk),
                };
                Some(Source::Keys { range, leading })
            }
        }
    }

    /// What is left after the entry `(key, primary)`, read in the order `desc` says.
    fn rest(&self, key: &Key, primary: &Key, desc: bool) -> Option<Source> {
        match self {
            Source::Get(_) => None,
            Source::Keys { range: r, leading } => Some(Source::Keys { range: if desc { r.before_key(primary) } else { r.after_key(primary) }, leading: *leading }),
            Source::Index { name, entries } => Some(Source::Index { name, entries: if desc { entries.before_entry(key, primary) } else { entries.after_entry(key, primary) } }),
        }
    }
}

/// The keys of an index that [`Source::index`] reads (and the console's `select`).
pub(crate) fn index_keys(prefix: Vec<u8>, next: Option<(Bound<Key>, Bound<Key>)>, whole: bool, last: bool) -> KeyRange {
    match next {
        _ if whole => KeyRange::only(&Key(prefix)),
        None => KeyRange::all().under(&prefix),
        // As `key_range` makes it, and `under` puts the prefix before it.
        Some(range) if last => key_range_of_keys(range).under(&prefix),
        // A field with more after it: its range takes in every key that goes on from it.
        Some((from, to)) => {
            let join = |k: &Key| [prefix.as_slice(), k.as_bytes()].concat();
            let from = match from {
                Bound::Included(k) => Some(Key(join(&k))),
                Bound::Excluded(k) => KeyRange::past(&join(&k)),
                Bound::Unbounded => (!prefix.is_empty()).then(|| Key(prefix.clone())),
            };
            let to = match to {
                Bound::Included(k) => KeyRange::past(&join(&k)),
                Bound::Excluded(k) => Some(Key(join(&k))),
                Bound::Unbounded => KeyRange::past(&prefix),
            };
            KeyRange { from, to }
        }
    }
}

/// [`key_range`], for keys already made.
pub(crate) fn key_range_of_keys((from, to): (Bound<Key>, Bound<Key>)) -> KeyRange {
    let after = |k: Key| {
        let mut b = k.0;
        b.push(0);
        Key(b)
    };
    KeyRange {
        from: match from {
            Bound::Included(k) => Some(k),
            Bound::Excluded(k) => Some(after(k)),
            Bound::Unbounded => None,
        },
        to: match to {
            Bound::Included(k) => Some(after(k)),
            Bound::Excluded(k) => Some(k),
            Bound::Unbounded => None,
        },
    }
}

/// What `query!`'s expansion calls: each value of a query is turned into its field's or key's
/// type here, so a wrong one is an error at the value.
#[doc(hidden)]
pub mod hidden {
    pub use super::{Position, Source};
    use crate::pure::envelope::IndexKey;

    /// Rows that say where they are, so [`super::Query::after`] can take one.
    #[diagnostic::on_unimplemented(
        message = "this query can't page with `.after`: {Self}",
        label = "its rows don't say where they are",
        note = "a query that SELECTs fields pages from them only if it selects its ORDER BY's fields (or those of the index it reads) and each model's primary key"
    )]
    pub trait Pages {}

    /// What [`crate::Tx::select`] takes: a [`super::Query`] or a [`super::GroupQuery`].
    #[diagnostic::on_unimplemented(
        message = "`tx.select` takes a query of rows or of groups",
        label = "not a query of rows or of groups",
        note = "a query of one value (`SELECT SUM(..)` with no `GROUP BY`) is read with `tx.select_value`"
    )]
    pub trait Select: Sealed {
        type Out;
        #[doc(hidden)]
        fn __select(&self, tx: &mut crate::Tx<'_>) -> Result<Vec<Self::Out>, crate::Error>;
    }

    /// Only this crate's queries are [`Select`].
    pub trait Sealed {}

    /// The range of an index's keys a grouped query reads: as [`Source::index`] narrows them.
    pub fn group_range(prefix: Vec<u8>, next: Option<(std::ops::Bound<Key>, std::ops::Bound<Key>)>, whole: bool, last: bool) -> KeyRange {
        super::index_keys(prefix, next, whole, last)
    }

    /// Distinct ranges, in key order (an `IN` may name a key twice).
    pub fn ranges(mut ranges: Vec<KeyRange>) -> Vec<KeyRange> {
        ranges.sort_by(|a, b| a.from.cmp(&b.from));
        ranges.dedup();
        ranges
    }

    /// What a `query!` that failed to compile stands for, beside its error. Not `!`, as
    /// `unimplemented!()` would be: rustc would then warn that the call taking the query is
    /// unreachable, beside the error that matters. Never called, as the crate doesn't compile.
    pub fn failed<T>() -> T {
        unreachable!("a `query!` that failed to compile")
    }

    /// A group's key, decoded as index `index`'s.
    pub fn group_key<M: Model, K: serde::de::DeserializeOwned>(index: Index<M, K>, key: &Key) -> Result<K, crate::Error> {
        crate::tx::key_of::<M, K>(index.name(), key)
    }

    /// A group's total, as sum `sum`'s type.
    pub fn group_total<M: Model, G: ?Sized, T: TryFrom<crate::Amount>>(sum: crate::Sum<M, G, T>, total: crate::Amount) -> Result<T, crate::Error> {
        crate::tx::total(&sum, total)
    }

    /// Sum `sum`'s totals over the groups in `ranges`, added up: as [`crate::Tx::sum_each`]
    /// reads them.
    pub fn sum_over<M: Model, G: ?Sized, T: TryFrom<crate::Amount>>(tx: &mut crate::Tx<'_>, sum: crate::Sum<M, G, T>, ranges: Vec<KeyRange>) -> Result<T, crate::Error> {
        let by = sum.by().ok_or_else(|| crate::Error::Invalid(format!("{}'s sum {} isn't grouped", M::NAME, sum.name())))?;
        let mut all = crate::Amount::ZERO;
        for r in ranges {
            for (_, t) in tx.group_totals::<M>(sum.name(), by, &r, usize::MAX)? {
                all += t;
            }
        }
        crate::tx::total(&sum, all)
    }

    /// The first (or last) key of index `index` in `ranges` (in key order): as
    /// [`crate::Tx::min_by`] (or [`crate::Tx::max_by`]) reads it, in each until one has a key.
    pub fn index_end<M: Model, K: crate::ToKey + serde::de::DeserializeOwned>(tx: &mut crate::Tx<'_>, index: Index<M, K>, mut ranges: Vec<KeyRange>, max: bool) -> Result<Option<K>, crate::Error> {
        if max {
            ranges.reverse();
        }
        for r in ranges {
            if let Some(k) = tx.index_end(index, r, max)? {
                return Ok(Some(k));
            }
        }
        Ok(None)
    }

    /// The first (or last) primary key in `range`: as [`crate::Tx::first_n`] (or
    /// [`crate::Tx::last_n`]) reads it, one row.
    pub fn key_end<M: Model>(tx: &mut crate::Tx<'_>, range: (std::ops::Bound<M::Key>, std::ops::Bound<M::Key>), max: bool) -> Result<Option<M::Key>, crate::Error> {
        let rows = if max { tx.last_n::<M>(range, 1)? } else { tx.first_n::<M>(range, 1)? };
        Ok(rows.into_iter().next().map(|m| m.primary_key()))
    }

    /// Whole rows.
    pub struct Whole;
    impl Pages for Whole {}

    /// A `SELECT` of fields that holds where each row is.
    pub struct Selected;
    impl Pages for Selected {}

    /// A row's entry in index `index`, with key `key`.
    pub fn entry(index: &str, key: crate::pure::key::Key) -> IndexKey {
        IndexKey { index: index.to_string(), key }
    }

    /// A comparison of a row with a position, for [`Position`].
    pub fn cmp<R>(f: impl Fn(&R) -> std::cmp::Ordering + Send + Sync + 'static) -> Option<super::Against<R>> {
        Some(Box::new(f))
    }
    use crate::pure::envelope::KeyRange;
    use crate::pure::key::{Key, ToKey};
    use crate::model::{Index, Model};
    use crate::id::Id;
    use crate::reference::{Follow, Ref};
    use crate::tx::Tx;
    use crate::Error;
    use std::cmp::Ordering;

    /// A value a query compares with a `T`: a `T`, or a reference to one (or, for a `String`,
    /// a `&str`; for a `Ref<M>`, an `Id<M>`; for an `Id<M>`, a `Ref<M>`).
    #[diagnostic::on_unimplemented(message = "`{Self}` can't be compared with a `{T}`", label = "expected a `{T}`, or a reference to one")]
    pub trait Arg<T> {
        fn arg(self) -> T;
    }

    impl<T> Arg<T> for T {
        fn arg(self) -> T {
            self
        }
    }

    impl<T: Clone> Arg<T> for &T {
        fn arg(self) -> T {
            self.clone()
        }
    }

    impl<T: Clone> Arg<T> for &&T {
        fn arg(self) -> T {
            (*self).clone()
        }
    }

    impl Arg<String> for &str {
        fn arg(self) -> String {
            self.to_owned()
        }
    }

    impl Arg<String> for &&str {
        fn arg(self) -> String {
            (*self).to_owned()
        }
    }

    impl Arg<String> for &&&str {
        fn arg(self) -> String {
            (**self).to_owned()
        }
    }

    // A `Ref` field compares with an `Id`, as `OrderIndex::customer.only(&id)` takes one, and
    // an `Id` field with a `Ref`: both hold the row's key.
    impl<M: Model> Arg<Ref<M>> for Id<M> {
        fn arg(self) -> Ref<M> {
            Ref::unchecked(self)
        }
    }

    impl<M: Model<Key: Clone>> Arg<Ref<M>> for &Id<M> {
        fn arg(self) -> Ref<M> {
            Ref::unchecked(self.clone())
        }
    }

    impl<M: Model<Key: Clone>> Arg<Ref<M>> for &&Id<M> {
        fn arg(self) -> Ref<M> {
            Ref::unchecked((*self).clone())
        }
    }

    impl<M: Model> Arg<Id<M>> for Ref<M> {
        fn arg(self) -> Id<M> {
            self.into_id()
        }
    }

    impl<M: Model<Key: Clone>> Arg<Id<M>> for &Ref<M> {
        fn arg(self) -> Id<M> {
            self.id().clone()
        }
    }

    impl<M: Model<Key: Clone>> Arg<Id<M>> for &&Ref<M> {
        fn arg(self) -> Id<M> {
            self.id().clone()
        }
    }

    /// Part `N` of a key over several fields.
    pub trait KeyPart<const N: usize> {
        type Part;
    }

    macro_rules! key_parts {
        ($($n:literal: ($($t:ident),+) => $p:ident;)+) => {
            $(impl<$($t),+> KeyPart<$n> for ($($t,)+) {
                type Part = $p;
            })+
        };
    }
    key_parts! {
        0: (A) => A;
        0: (A, B) => A; 1: (A, B) => B;
        0: (A, B, C) => A; 1: (A, B, C) => B; 2: (A, B, C) => C;
        0: (A, B, C, D) => A; 1: (A, B, C, D) => B; 2: (A, B, C, D) => C; 3: (A, B, C, D) => D;
        0: (A, B, C, D, E) => A; 1: (A, B, C, D, E) => B; 2: (A, B, C, D, E) => C; 3: (A, B, C, D, E) => D; 4: (A, B, C, D, E) => E;
        0: (A, B, C, D, E, F) => A; 1: (A, B, C, D, E, F) => B; 2: (A, B, C, D, E, F) => C; 3: (A, B, C, D, E, F) => D; 4: (A, B, C, D, E, F) => E; 5: (A, B, C, D, E, F) => F;
    }

    /// A value of the field `field` reads.
    pub fn field<M, T, V: Arg<T>>(_field: fn(&M) -> &T, v: V) -> T {
        v.arg()
    }

    /// A value of the `Option` field `field` reads, when it is `Some`.
    pub fn opt_field<M, T, V: Arg<T>>(_field: fn(&M) -> &Option<T>, v: V) -> T {
        v.arg()
    }

    /// Values of the field `field` reads (`IN {list}`).
    pub fn fields<M, T, I: IntoIterator<Item: Arg<T>>>(_field: fn(&M) -> &T, list: I) -> Vec<T> {
        list.into_iter().map(Arg::arg).collect()
    }

    pub fn opt_fields<M, T, I: IntoIterator<Item: Arg<T>>>(_field: fn(&M) -> &Option<T>, list: I) -> Vec<T> {
        list.into_iter().map(Arg::arg).collect()
    }

    /// A primary key of `M`.
    pub fn pk<M: Model, V: Arg<M::Key>>(v: V) -> M::Key {
        v.arg()
    }

    pub fn pks<M: Model, I: IntoIterator<Item: Arg<M::Key>>>(list: I) -> Vec<M::Key> {
        list.into_iter().map(Arg::arg).collect()
    }

    /// Field `N`'s part of a primary key of several fields.
    pub fn pk_part<const N: usize, M: Model<Key: KeyPart<N>>, V: Arg<<M::Key as KeyPart<N>>::Part>>(v: V) -> <M::Key as KeyPart<N>>::Part {
        v.arg()
    }

    pub fn pk_parts<const N: usize, M: Model<Key: KeyPart<N>>, I: IntoIterator<Item: Arg<<M::Key as KeyPart<N>>::Part>>>(list: I) -> Vec<<M::Key as KeyPart<N>>::Part> {
        list.into_iter().map(Arg::arg).collect()
    }

    /// A key of an index over one field, or made by a function.
    pub fn key<M, K, V: Arg<K>>(_index: Index<M, K>, v: V) -> K {
        v.arg()
    }

    pub fn keys<M, K, I: IntoIterator<Item: Arg<K>>>(_index: Index<M, K>, list: I) -> Vec<K> {
        list.into_iter().map(Arg::arg).collect()
    }

    /// Field `N`'s part of a key of an index over several fields.
    pub fn key_part<const N: usize, M, K: KeyPart<N>, V: Arg<K::Part>>(_index: Index<M, K>, v: V) -> K::Part {
        v.arg()
    }

    pub fn key_parts<const N: usize, M, K: KeyPart<N>, I: IntoIterator<Item: Arg<K::Part>>>(_index: Index<M, K>, list: I) -> Vec<K::Part> {
        list.into_iter().map(Arg::arg).collect()
    }

    /// The rows of `J` a join finds by primary key, as [`crate::Tx::get`] (or
    /// [`crate::Tx::follow`]) reads them: none for no key (a `None` reference).
    pub fn join_get<J: Model>(tx: &mut Tx<'_>, key: Option<Key>) -> Result<Vec<J>, Error> {
        let Some(key) = key else { return Ok(Vec::new()) };
        Ok(tx.page::<J>(&Source::Get(key), false, 1)?.into_iter().map(|(_, _, j)| j).collect())
    }

    /// The rows of `J` a join finds by index `index`, as [`crate::Tx::all_by`] reads them.
    pub fn join_all<J: Model>(tx: &mut Tx<'_>, index: &'static str, key: Option<Key>) -> Result<Vec<J>, Error> {
        let Some(key) = key else { return Ok(Vec::new()) };
        let source = Source::Index { name: index, entries: KeyRange::only(&key).into() };
        Ok(tx.page::<J>(&source, false, usize::MAX)?.into_iter().map(|(_, _, j)| j).collect())
    }

    /// A reference's key, to join the model it names by primary key.
    pub fn ref_key<J: Model, R: Follow<Model = J>>(r: &R) -> Option<Key> {
        Some(r.target().to_key())
    }

    pub fn opt_ref_key<J: Model, R: Follow<Model = J>>(r: &Option<R>) -> Option<Key> {
        r.as_ref().map(|r| r.target().to_key())
    }

    /// A primary key of `S`, to join the row of `J` that has it for its own (a delivery keyed by
    /// its order).
    pub fn own_key<S: Model, J: Model<Key = Id<S>>>(pk: &S::Key) -> Option<Key> {
        Some(pk.to_key())
    }

    /// A primary key of `S`, to join the rows of `J` whose index `_index` holds references to
    /// it (a `Ref<S>`'s key is its row's primary key's).
    pub fn ref_index_key<S: Model, J, K: Follow<Model = S>>(_index: Index<J, K>, pk: &S::Key) -> Option<Key> {
        Some(pk.to_key())
    }

    /// A field a join matches with a key of type `K`: one of type `K`.
    #[diagnostic::on_unimplemented(
        message = "a `{Self}` can't be joined with a `{K}`",
        label = "a join matches this with a `{K}`",
        note = "join on a field of the key's type, or on a top-level `Ref` or `Id` to the model joined; a reference inside a list or struct can't be joined (use `tx.follow` for each, or `tx.belonging_to`)"
    )]
    pub trait JoinsWith<K> {
        fn join_key(&self) -> Key;
    }

    impl<K: ToKey> JoinsWith<K> for K {
        fn join_key(&self) -> Key {
            self.to_key()
        }
    }

    /// A value of `J`'s primary key's type, to join `J` by it.
    pub fn pk_key<J: Model, V: JoinsWith<J::Key>>(v: &V) -> Option<Key> {
        Some(v.join_key())
    }

    pub fn opt_pk_key<J: Model, V: JoinsWith<J::Key>>(v: &Option<V>) -> Option<Key> {
        v.as_ref().map(JoinsWith::join_key)
    }

    /// A value of index `_index`'s key's type, to join its model by it.
    pub fn index_key<J, K, V: JoinsWith<K>>(_index: Index<J, K>, v: &V) -> Option<Key> {
        Some(v.join_key())
    }

    pub fn opt_index_key<J, K, V: JoinsWith<K>>(_index: Index<J, K>, v: &Option<V>) -> Option<Key> {
        v.as_ref().map(JoinsWith::join_key)
    }

    /// A row's primary key, as a key.
    pub fn pk_bytes<M: Model>(m: &M) -> Key {
        m.primary_key().to_key()
    }

    /// A value's key.
    pub fn bytes<K: ToKey + ?Sized>(k: &K) -> Key {
        k.to_key()
    }

    /// Appends a value's key.
    pub fn push<K: ToKey + ?Sized>(k: &K, out: &mut Vec<u8>) {
        k.write_key(out);
    }

    /// One source for each distinct key, in the keys' order: an `IN`'s look-ups.
    pub fn distinct(mut sources: Vec<(Vec<u8>, Source)>) -> Vec<Source> {
        sources.sort_by(|a, b| a.0.cmp(&b.0));
        sources.dedup_by(|a, b| a.0 == b.0);
        sources.into_iter().map(|(_, s)| s).collect()
    }

    /// `LIKE "prefix%"`.
    pub fn like<S: AsRef<str> + ?Sized>(s: &S, prefix: &str) -> bool {
        s.as_ref().starts_with(prefix)
    }

    /// The order of two fields' values, for `ORDER BY` (a NaN as equal to anything).
    pub fn order<T: PartialOrd + ?Sized>(a: &T, b: &T) -> Ordering {
        a.partial_cmp(b).unwrap_or(Ordering::Equal)
    }
}
