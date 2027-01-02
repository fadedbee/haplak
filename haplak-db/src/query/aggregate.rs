//! Queries that add up: [`GroupQuery`] (`GROUP BY`) and [`ValueQuery`] (one `COUNT(*)`,
//! `SUM`, `MIN` or `MAX`), made by `query!` and read from what the database keeps (an index's
//! counts, declared sums and the ends of an index), never from rows.

use super::{hidden, Project, Sort};
use crate::pure::amount::Amount;
use crate::pure::envelope::KeyRange;
use crate::pure::key::Key;
use crate::model::Model;
use crate::tx::Tx;
use crate::Error;
use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::marker::PhantomData;
use std::sync::Arc;

type Decode<R> = Arc<dyn Fn(&Key, usize, &[Amount]) -> Result<R, Error> + Send + Sync>;
type Compare<R> = Arc<dyn Fn(&R) -> Ordering + Send + Sync>;
type KeyOf<Out> = Arc<dyn Fn(&Out) -> Key + Send + Sync>;
type Against<R, Out> = Arc<dyn Fn(&R, &Out) -> Ordering + Send + Sync>;
type ReadValue<T> = Arc<dyn Fn(&mut Tx<'_>) -> Result<T, Error> + Send + Sync>;

/// Where a group a grouped query gave is, for [`GroupQuery::after`]: its key's bytes, and (for
/// a query that sorts in memory) how a group compares with it, by the `ORDER BY`.
struct GroupAt<R, Out> {
    key: KeyOf<Out>,
    cmp: Option<Against<R, Out>>,
}

impl<R, Out> Clone for GroupAt<R, Out> {
    fn clone(&self) -> Self {
        GroupAt { key: self.key.clone(), cmp: self.cmp.clone() }
    }
}

/// A grouped query of model `M`: one group for each key of an index (`GROUP BY`), with its
/// kept count (`COUNT(*)`) and its totals in kept sums (`SUM`), read without reading a row.
/// Made by `query!` and run by [`Tx::select`], it gives `Out`s: tuples, in the `SELECT`'s
/// order (or one value, for one item). `R` is a group as read: its key, its count and its
/// totals. As a [`super::Query`], it holds its values, so it can be kept, run again, limited
/// and paged with [`GroupQuery::after`] (if it selects every grouped field, and anything its
/// `ORDER BY` names: `P` says).
///
/// ```
/// # use haplak_db::{query, Ref};
/// # use serde::{Deserialize, Serialize};
/// # #[haplak_db::model(table_id = 1, version = 1)]
/// # #[derive(Serialize, Deserialize, Clone, Debug)]
/// # pub struct User { #[primary_key] pub id: u64 }
/// # #[haplak_db::model(table_id = 2, version = 1)]
/// # #[derive(Serialize, Deserialize, Clone, Debug)]
/// # pub struct Order {
/// #     #[primary_key] pub id: u64,
/// #     pub customer: Ref<User>,
/// #     pub placed_on: u32,
/// #     #[sum] #[sum(by = customer)] pub total_pence: u64,
/// # }
/// fn spending(tx: &mut haplak_db::Tx<'_>) -> Result<Vec<(Ref<User>, usize, u128)>, haplak_db::Error> {
///     tx.select(&query!(SELECT customer, COUNT(*), SUM(total_pence) FROM Order GROUP BY customer))
/// }
/// ```
///
/// Only what is kept is grouped: a field with no index of its own is a compile error.
///
/// ```compile_fail
/// # use haplak_db::{query, Ref};
/// # use serde::{Deserialize, Serialize};
/// # #[haplak_db::model(table_id = 1, version = 1)]
/// # #[derive(Serialize, Deserialize, Clone, Debug)]
/// # pub struct User { #[primary_key] pub id: u64 }
/// # #[haplak_db::model(table_id = 2, version = 1)]
/// # #[derive(Serialize, Deserialize, Clone, Debug)]
/// # pub struct Order {
/// #     #[primary_key] pub id: u64,
/// #     pub customer: Ref<User>,
/// #     pub placed_on: u32,
/// #     #[sum] #[sum(by = customer)] pub total_pence: u64,
/// # }
/// let q = query!(SELECT placed_on, COUNT(*) FROM Order GROUP BY placed_on);
/// ```
///
/// A query that doesn't select every grouped field can't page with `.after`:
///
/// ```compile_fail
/// # use haplak_db::{query, Ref};
/// # use serde::{Deserialize, Serialize};
/// # #[haplak_db::model(table_id = 1, version = 1)]
/// # #[derive(Serialize, Deserialize, Clone, Debug)]
/// # pub struct User { #[primary_key] pub id: u64 }
/// # #[haplak_db::model(table_id = 2, version = 1)]
/// # #[derive(Serialize, Deserialize, Clone, Debug)]
/// # pub struct Order {
/// #     #[primary_key] pub id: u64,
/// #     pub customer: Ref<User>,
/// #     pub placed_on: u32,
/// #     #[sum] #[sum(by = customer)] pub total_pence: u64,
/// # }
/// let q = query!(SELECT COUNT(*) FROM Order GROUP BY customer LIMIT 10);
/// let next = q.clone().after(&3);
/// ```
pub struct GroupQuery<M, R, Out = R, P = hidden::Whole> {
    index: &'static str,
    /// The ranges of the index's keys read, in key order (one for each value of an `IN`).
    ranges: Vec<KeyRange>,
    /// The sums read, by name, each grouped by the index.
    sums: Vec<&'static str>,
    decode: Decode<R>,
    sort: Option<Sort<R>>,
    limit: Option<usize>,
    /// Only the groups after this (from `.after`, on a query that sorts in memory).
    after: Option<(Key, Compare<R>)>,
    project: Project<R, Out>,
    position: Option<GroupAt<R, Out>>,
    explain: &'static str,
    _types: PhantomData<fn() -> (M, P)>,
}

impl<M, R, Out, P> Clone for GroupQuery<M, R, Out, P> {
    fn clone(&self) -> Self {
        GroupQuery {
            index: self.index,
            ranges: self.ranges.clone(),
            sums: self.sums.clone(),
            decode: self.decode.clone(),
            sort: self.sort.clone(),
            limit: self.limit,
            after: self.after.clone(),
            project: self.project.clone(),
            position: self.position.clone(),
            explain: self.explain,
            _types: PhantomData,
        }
    }
}

impl<M, R, Out, P> std::fmt::Debug for GroupQuery<M, R, Out, P> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GroupQuery").field("plan", &self.explain).field("limit", &self.limit).finish_non_exhaustive()
    }
}

impl<M: Model, R: 'static> GroupQuery<M, R, R> {
    /// The groups of index `index` in `ranges`, with the totals of `sums`, each made an `R` by
    /// `decode` (from its key, its count and its totals, in `sums`' order).
    #[doc(hidden)]
    pub fn __new(explain: &'static str, index: &'static str, ranges: Vec<KeyRange>, sums: Vec<&'static str>, decode: impl Fn(&Key, usize, &[Amount]) -> Result<R, Error> + Send + Sync + 'static) -> Self {
        GroupQuery {
            index,
            ranges,
            sums,
            decode: Arc::new(decode),
            sort: None,
            limit: None,
            after: None,
            project: Arc::new(|r| r),
            position: None,
            explain,
            _types: PhantomData,
        }
    }
}

impl<M: Model, R: 'static, Out, P> GroupQuery<M, R, Out, P> {
    /// At most `n` groups, in place of the query's `LIMIT`, if it has one.
    pub fn limit(mut self, n: usize) -> Self {
        self.limit = Some(n);
        self
    }

    /// Only the groups that come after `last` (in the query's order): the next page, given
    /// the last group of this one. In key order, the reading starts after `last`'s key; sorted
    /// in memory (`ORDER BY SUM(..)`), every group is read, and those after it kept. `last` is
    /// a group the query gave, which must hold every grouped field (and what the `ORDER BY`
    /// names), or this is a compile error naming the fields to add.
    pub fn after(mut self, last: &Out) -> Self
    where
        P: hidden::Pages,
        Out: Clone + Send + Sync + 'static,
    {
        let Some(GroupAt { key, cmp }) = self.position.clone() else { unreachable!("`P: Pages` is a query whose groups say where they are") };
        let key = key(last);
        match (self.sort.is_some(), cmp) {
            (true, Some(cmp)) => {
                let last = last.clone();
                self.after = Some((key, Arc::new(move |r| cmp(r, &last))));
            }
            _ => self.ranges = self.ranges.into_iter().map(|r| r.after_key(&key)).filter(|r| !r.is_empty()).collect(),
        }
        self
    }

    /// How it reads, as text: `groups of index customer (all), counted`.
    pub fn explain(&self) -> &str {
        self.explain
    }

    #[doc(hidden)]
    pub fn __sort(mut self, order: impl Fn(&R, &R) -> Ordering + Send + Sync + 'static) -> Self {
        self.sort = Some(Arc::new(order));
        self
    }

    /// What each group is made into, by a `SELECT` that holds every part of the key: `key`
    /// makes its bytes from what a group is made into.
    #[doc(hidden)]
    pub fn __project_paged<O>(self, project: impl Fn(R) -> O + Send + Sync + 'static, key: impl Fn(&O) -> Key + Send + Sync + 'static) -> GroupQuery<M, R, O, hidden::Selected> {
        self.projected(Arc::new(project), Some(GroupAt { key: Arc::new(key), cmp: None }))
    }

    /// As [`GroupQuery::__project_paged`], for a query that sorts in memory: `cmp` compares a
    /// group with what one was made into, by the `ORDER BY`.
    #[doc(hidden)]
    pub fn __project_sorted<O>(
        self,
        project: impl Fn(R) -> O + Send + Sync + 'static,
        key: impl Fn(&O) -> Key + Send + Sync + 'static,
        cmp: impl Fn(&R, &O) -> Ordering + Send + Sync + 'static,
    ) -> GroupQuery<M, R, O, hidden::Selected> {
        self.projected(Arc::new(project), Some(GroupAt { key: Arc::new(key), cmp: Some(Arc::new(cmp)) }))
    }

    /// What each group is made into, by a `SELECT` that doesn't say where a group is: `Q` is a
    /// type named after the fields it lacks.
    #[doc(hidden)]
    pub fn __project<O, Q>(self, project: impl Fn(R) -> O + Send + Sync + 'static) -> GroupQuery<M, R, O, Q> {
        self.projected(Arc::new(project), None)
    }

    fn projected<O, Q>(self, project: Project<R, O>, position: Option<GroupAt<R, O>>) -> GroupQuery<M, R, O, Q> {
        GroupQuery {
            index: self.index,
            ranges: self.ranges,
            sums: self.sums,
            decode: self.decode,
            sort: self.sort,
            limit: self.limit,
            after: self.after,
            project,
            position,
            explain: self.explain,
            _types: PhantomData,
        }
    }

    /// The groups, each with its key's bytes, at most `limit` of them.
    fn groups(&self, tx: &mut Tx<'_>) -> Result<Vec<(Key, R)>, Error> {
        let mut out: Vec<(Key, R)> = Vec::new();
        let want = if self.sort.is_some() { usize::MAX } else { self.limit.unwrap_or(usize::MAX) };
        for range in &self.ranges {
            if out.len() >= want {
                break;
            }
            let counts = tx.group_counts::<M>(self.index, range, want - out.len())?;
            let Some((last, _)) = counts.last() else { continue };
            // With a limit, the totals of only the groups counted.
            let counted = if want == usize::MAX { range.clone() } else { range.through_key(last) };
            let mut totals: Vec<BTreeMap<Key, Amount>> = Vec::new();
            for sum in &self.sums {
                totals.push(tx.group_totals::<M>(sum, self.index, &counted, usize::MAX)?.into_iter().collect());
            }
            for (key, n) in counts {
                let amounts: Vec<Amount> = totals.iter().map(|t| t.get(&key).copied().unwrap_or(Amount::ZERO)).collect();
                let r = (self.decode)(&key, n, &amounts)?;
                out.push((key, r));
            }
        }
        if let Some(sort) = &self.sort {
            // Groups that sort alike are in key order.
            out.sort_by(|(ka, a), (kb, b)| sort(a, b).then_with(|| ka.cmp(kb)));
            if let Some((last, cmp)) = &self.after {
                out.retain(|(k, r)| cmp(r).then_with(|| k.cmp(last)) == Ordering::Greater);
            }
            if let Some(n) = self.limit {
                out.truncate(n);
            }
        }
        Ok(out)
    }
}

/// A query of one value of model `M`'s, a `T`: a `COUNT(*)`, `SUM`, `MIN` or `MAX` without
/// `GROUP BY`. Made by `query!`, and run by [`Tx::select_value`]. It reads what the
/// [`Tx`] method it stands for reads: [`Tx::count`] or [`Tx::count_by`] (or rows, counted, as
/// [`Tx::select_count`] does), [`Tx::sum`], [`Tx::sum_by`], [`Tx::sum_each`] added up, or
/// [`Tx::min_by`] and [`Tx::max_by`].
///
/// ```
/// # use haplak_db::{query, Ref};
/// # use serde::{Deserialize, Serialize};
/// # #[haplak_db::model(table_id = 1, version = 1)]
/// # #[derive(Serialize, Deserialize, Clone, Debug)]
/// # pub struct User { #[primary_key] pub id: u64 }
/// # #[haplak_db::model(table_id = 2, version = 1)]
/// # #[derive(Serialize, Deserialize, Clone, Debug)]
/// # pub struct Order {
/// #     #[primary_key] pub id: u64,
/// #     pub customer: Ref<User>,
/// #     pub placed_on: u32,
/// #     #[sum] #[sum(by = customer)] pub total_pence: u64,
/// # }
/// fn takings(tx: &mut haplak_db::Tx<'_>, me: &Ref<User>) -> Result<u128, haplak_db::Error> {
///     tx.select_value(&query!(SELECT SUM(total_pence) FROM Order WHERE customer = {me}))
/// }
/// ```
///
/// It is read with `select_value`, not `select`:
///
/// ```compile_fail
/// # use haplak_db::{query, Ref};
/// # use serde::{Deserialize, Serialize};
/// # #[haplak_db::model(table_id = 1, version = 1)]
/// # #[derive(Serialize, Deserialize, Clone, Debug)]
/// # pub struct User { #[primary_key] pub id: u64 }
/// # #[haplak_db::model(table_id = 2, version = 1)]
/// # #[derive(Serialize, Deserialize, Clone, Debug)]
/// # pub struct Order {
/// #     #[primary_key] pub id: u64,
/// #     pub customer: Ref<User>,
/// #     pub placed_on: u32,
/// #     #[sum] #[sum(by = customer)] pub total_pence: u64,
/// # }
/// fn takings(tx: &mut haplak_db::Tx<'_>) -> Result<Vec<u128>, haplak_db::Error> {
///     tx.select(&query!(SELECT SUM(total_pence) FROM Order))
/// }
/// ```
///
/// And a sum that isn't kept for what the `WHERE` narrows is a compile error:
///
/// ```compile_fail
/// # use haplak_db::{query, Ref};
/// # use serde::{Deserialize, Serialize};
/// # #[haplak_db::model(table_id = 1, version = 1)]
/// # #[derive(Serialize, Deserialize, Clone, Debug)]
/// # pub struct User { #[primary_key] pub id: u64 }
/// # #[haplak_db::model(table_id = 2, version = 1)]
/// # #[derive(Serialize, Deserialize, Clone, Debug)]
/// # pub struct Order {
/// #     #[primary_key] pub id: u64,
/// #     pub customer: Ref<User>,
/// #     pub placed_on: u32,
/// #     #[sum] #[sum(by = customer)] pub total_pence: u64,
/// # }
/// let q = query!(SELECT SUM(total_pence) FROM Order WHERE placed_on = 3);
/// ```
pub struct ValueQuery<M, T> {
    read: ReadValue<T>,
    explain: &'static str,
    _model: PhantomData<fn() -> M>,
}

impl<M, T> Clone for ValueQuery<M, T> {
    fn clone(&self) -> Self {
        ValueQuery { read: self.read.clone(), explain: self.explain, _model: PhantomData }
    }
}

impl<M, T> std::fmt::Debug for ValueQuery<M, T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ValueQuery").field("plan", &self.explain).finish_non_exhaustive()
    }
}

impl<M: Model, T> ValueQuery<M, T> {
    #[doc(hidden)]
    pub fn __new(explain: &'static str, read: impl Fn(&mut Tx<'_>) -> Result<T, Error> + Send + Sync + 'static) -> Self {
        ValueQuery { read: Arc::new(read), explain, _model: PhantomData }
    }

    /// How it reads, as text: `sum total_pence_by_customer, over index customer = {me}`.
    pub fn explain(&self) -> &str {
        self.explain
    }
}

impl Tx<'_> {
    /// The value query `q` gives: a count, a total, or the smallest or largest key (an
    /// `Option`, `None` if there are none), read from what the database keeps.
    pub fn select_value<M: Model, T>(&mut self, q: &ValueQuery<M, T>) -> Result<T, Error> {
        (q.read)(self)
    }
}

impl<M: Model, R: 'static, Out, P> hidden::Select for GroupQuery<M, R, Out, P> {
    type Out = Out;

    fn __select(&self, tx: &mut Tx<'_>) -> Result<Vec<Out>, Error> {
        Ok(self.groups(tx)?.into_iter().map(|(_, r)| (self.project)(r)).collect())
    }
}

impl<M, R, Out, P> hidden::Sealed for GroupQuery<M, R, Out, P> {}
