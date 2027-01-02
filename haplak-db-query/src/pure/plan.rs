//! A [`Query`] and its models to a [`Plan`]: which key or index it reads, over which range,
//! and what is left to filter, sort and limit. Deterministic, and with no statistics, so the
//! same query is always read the same way.

use super::lexer::Span;
use super::parse::{Agg, CmpOp, Count, Expr, FieldRef, Item, Literal, Name, OrderItem, Projection, Query, Value};
use super::QueryError;

/// What the planner needs to know of a model: from `#[haplak_db::model]` (through `query!`'s
/// hidden macro) or from its recorded description (in the console).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelInfo {
    /// Its Rust name: `Product`.
    pub name: String,
    /// The fields its primary key is made of, in order (most keys have one).
    pub primary_key: Vec<String>,
    pub fields: Vec<FieldInfo>,
    /// Its secondary indexes, in the order declared.
    pub indexes: Vec<IndexInfo>,
    /// Its declared sums (`#[sum]`), in the order declared.
    pub sums: Vec<SumInfo>,
    /// For a view (`#[haplak_db::db_view]`): what it is of. Its keys and indexes are then that
    /// model's, and `fields` has that model's and its own.
    pub view: Option<ViewInfo>,
}

/// A view: a model's rows, each with fields of its own (totals kept for the row, and values
/// worked out from it), which no key or index finds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ViewInfo {
    /// The model it is of: `Product`.
    pub of: String,
    /// Its own fields: `held`, `available`.
    pub own: Vec<String>,
}

impl ModelInfo {
    /// Whether `field` is a view's own, not its model's.
    pub fn is_own(&self, field: &str) -> bool {
        self.view.as_ref().is_some_and(|v| v.own.iter().any(|f| f == field))
    }
}

/// A sum the database keeps.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SumInfo {
    /// Its name: `total_pence_by_customer`.
    pub name: String,
    /// The field it adds up (`None`: it adds what a function makes of each row, which no
    /// query names).
    pub field: Option<String>,
    /// The index it is kept for each key of (`#[sum(by = customer)]`), or `None` for one
    /// total over the model.
    pub by: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FieldInfo {
    pub name: String,
    /// An `Option`.
    pub optional: bool,
    pub kind: FieldKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FieldKind {
    Plain,
    /// A `Ref<M>` or `Id<M>` (or an `Option` of one) at the top of the row: one a join can
    /// follow, to model `target`.
    Reference { target: String },
    /// An unchecked `Id<M>` (or an `Option` of one) at the top of the row: a join with `ON`
    /// follows it as it follows a `Reference`, but leaving out `ON` never chooses it (its row
    /// may be gone, and a model that gains one shouldn't make a query ambiguous).
    Id { target: String },
    /// A list or struct holding references (`Order.lines`), which a join can't follow.
    HoldsReferences,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexInfo {
    pub name: String,
    pub on: IndexOn,
    pub unique: bool,
    /// Rows whose key is `None` aren't in it.
    pub optional: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IndexOn {
    /// Its keys are these fields' values, in order.
    Fields(Vec<String>),
    /// A function makes its keys from the row: chosen only by `USE INDEX`, as its name may be
    /// a field's whose values it doesn't hold.
    Function,
}

/// The primary key, or a secondary index.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeyRef {
    PrimaryKey,
    Index(String),
}

/// A range of a key: equal to `eq` in its first parts, then within the bounds in the next.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KeyRange {
    pub eq: Vec<Value>,
    /// The lower bound of the next part, and whether it is included.
    pub from: Option<(Value, bool)>,
    pub to: Option<(Value, bool)>,
    /// A string prefix of the next part (`LIKE "abc%"`).
    pub prefix: Option<String>,
}

impl KeyRange {
    /// Whether it is the whole key.
    pub fn is_all(&self) -> bool {
        self.eq.is_empty() && self.from.is_none() && self.to.is_none() && self.prefix.is_none()
    }
}

/// How the rows are found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Access {
    /// Every row, in primary-key order.
    Full,
    /// One range of a key.
    Range { key: KeyRef, range: KeyRange },
    /// One look-up for each distinct value of the next part (`IN`), under `eq`.
    Lookups { key: KeyRef, eq: Vec<Value>, values: Vec<Value> },
    /// No term uses a key, but `ORDER BY` names one: read it in that order.
    InOrder { key: KeyRef, desc: bool },
}

/// The order rows come out in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OrderPlan {
    /// As read: the key's order (with no `ORDER BY`, or one the reading matches).
    AsRead,
    /// As read, from the other end (`DESC`).
    Reversed,
    /// Sorted in memory, after reading.
    Sorted(Vec<OrderItem>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JoinBy {
    /// `ON` names the joined model's primary key: a `get` for each row.
    Get,
    /// `ON` names a field of the joined model with an index: `all_by` for each row.
    AllBy(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JoinPlan {
    pub model: String,
    /// The field of a model already read whose value is looked up.
    pub from: FieldRef,
    /// The joined model's field it is matched with.
    pub to: FieldRef,
    pub by: JoinBy,
}

/// A query that may read every row although it says what it wants: `query!` turns it into a
/// compiler warning, at the `WHERE` (or the `LIMIT`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Warning {
    pub message: String,
    pub at: Span,
}

/// What a query that adds up gives, from numbers the database keeps.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Aggregate {
    /// `GROUP BY`: one group for each key of the index [`Plan::access`] reads (its whole key,
    /// in order), with the items selected.
    Groups { index: String, items: Vec<GroupItem> },
    /// `COUNT(*)`: rows counted as for any query (with a kept count when
    /// [`Plan::counted_by_key`]).
    Count,
    /// `SUM(f)`: the kept sum called `sum`, over the model ([`Access::Full`]), or added up over
    /// the keys of its index [`Plan::access`] reads.
    Sum { sum: String },
    /// `MIN(f)` (or `MAX`): the first (or last) key in the range [`Plan::access`] reads.
    End { max: bool },
}

/// One item of a grouped query, in `SELECT` order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GroupItem {
    /// The `n`th part of the group's key.
    Part(usize),
    /// `COUNT(*)`: the group's kept count.
    Count,
    /// `SUM(f)`: the group's total in the kept sum of this name.
    Sum(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    pub model: String,
    pub access: Access,
    /// What is left of the `WHERE`, checked on each row read.
    pub filter: Option<Expr>,
    pub order: OrderPlan,
    pub limit: Option<Count>,
    pub joins: Vec<JoinPlan>,
    pub warning: Option<Warning>,
    /// What a query that adds up gives: `None` for rows.
    pub aggregate: Option<Aggregate>,
}

impl Plan {
    /// Whether a count of its rows is a number the database keeps (`Tx::count` or
    /// `Tx::count_by`), rather than rows read and counted.
    pub fn counted_by_key(&self) -> bool {
        self.filter.is_none()
            && self.joins.is_empty()
            && match &self.access {
                Access::Full => true,
                Access::Range { key: KeyRef::Index(_), range } => range.from.is_none() && range.to.is_none() && range.prefix.is_none() && !range.eq.is_empty(),
                _ => false,
            }
    }

    /// Whether rows are read in batches until enough pass the filter: a `LIMIT` with a filter
    /// (taking `LIMIT` rows and then filtering would give too few).
    pub fn batched(&self) -> bool {
        self.limit.is_some() && self.filter.is_some()
    }
}

/// How each model is described, by its name (the path's last segment).
fn model<'a>(models: &'a [ModelInfo], name: &str, at: Span) -> Result<&'a ModelInfo, QueryError> {
    models.iter().find(|m| m.name == name).ok_or_else(|| QueryError::new(format!("there's no model called `{name}`"), at))
}

/// A key the planner may read: the primary key, or an index over fields.
struct Candidate<'a> {
    key: KeyRef,
    fields: &'a [String],
    unique: bool,
    optional: bool,
}

/// One way of reading a key that the `WHERE` allows: the access, which `AND` terms it uses
/// (their positions), and how many of the key's parts it fixes.
struct Way<'a> {
    access: Access,
    used: Vec<usize>,
    fixed: usize,
    candidate: &'a Candidate<'a>,
}

/// The plan for `q`, whose `FROM` model and joined models are among `models`.
pub fn plan(q: &Query, models: &[ModelInfo]) -> Result<Plan, QueryError> {
    let from = model(models, q.from.name(), q.from.at())?;
    check_fields(q, from, models)?;
    check_views(q, from, models)?;
    let mut aggregate = None;
    if let Projection::Aggregates(items) = &q.projection {
        if items[0].agg != Some(Agg::Count) || q.group.is_some() {
            return plan_aggregate(q, from, items);
        }
        // `COUNT(*)`: the rows are found as for any query, and counted.
        aggregate = Some(Aggregate::Count);
    }

    // The index `USE INDEX` names stands for its key in `WHERE` and `ORDER BY`.
    let forced = match &q.use_index {
        Some(n) => {
            let Some(i) = from.indexes.iter().find(|i| i.name == n.text) else {
                return Err(QueryError::new(format!("{} has no index called `{}`", from.name, n.text), n.at));
            };
            if i.on == IndexOn::Function && from.fields.iter().any(|f| f.name == n.text) {
                return Err(QueryError::new(format!("`{}` is both a field of {} and an index made by a function, so the query can't tell which it means: give the index another name", n.text, from.name), n.at));
            }
            Some(i)
        }
        None => None,
    };

    let mut candidates = vec![Candidate { key: KeyRef::PrimaryKey, fields: &from.primary_key, unique: true, optional: false }];
    let function_key: Vec<String>;
    match forced {
        Some(i) => {
            let fields: &[String] = match &i.on {
                IndexOn::Fields(f) => f,
                IndexOn::Function => {
                    function_key = vec![i.name.clone()];
                    &function_key
                }
            };
            candidates = vec![Candidate { key: KeyRef::Index(i.name.clone()), fields, unique: i.unique, optional: i.optional }];
        }
        None => {
            for i in &from.indexes {
                if let IndexOn::Fields(f) = &i.on {
                    candidates.push(Candidate { key: KeyRef::Index(i.name.clone()), fields: f, unique: i.unique, optional: i.optional });
                }
            }
        }
    }

    let terms: Vec<&Expr> = q.filter.as_ref().map_or_else(Vec::new, |(_, e)| e.and_terms());
    let own = |f: &FieldRef| f.model.as_ref().is_none_or(|m| m.text == from.name);

    // Every way each key can be read, then the best: the primary key's, a unique index's,
    // the one fixing most parts, the first written.
    let ways: Vec<Way> = candidates.iter().filter_map(|c| way(c, &terms, &own)).collect();
    let best = ways.into_iter().enumerate().min_by_key(|(n, o)| (o.candidate.key != KeyRef::PrimaryKey, !o.candidate.unique, std::cmp::Reverse(o.fixed), o.used.first().copied().unwrap_or(usize::MAX), *n)).map(|(_, o)| o);

    let (access, used, read_fields): (Access, Vec<usize>, Vec<String>) = match best {
        Some(o) => {
            let fixed_eq = match &o.access {
                Access::Range { range, .. } => range.eq.len(),
                _ => usize::MAX,
            };
            (o.access, o.used, next_parts(o.candidate.fields, fixed_eq, &from.primary_key))
        }
        None => in_order(q, &candidates, &terms, &own).unwrap_or((Access::Full, Vec::new(), from.primary_key.clone())),
    };
    let access = match (forced, access) {
        // `USE INDEX` with no term on it reads the whole index, in its order.
        (Some(i), Access::Full) => Access::Range { key: KeyRef::Index(i.name.clone()), range: KeyRange::default() },
        (_, a) => a,
    };
    let read_fields = if forced.is_some() && used.is_empty() && !matches!(access, Access::InOrder { .. }) { candidates[0].fields.to_vec() } else { read_fields };

    // What's left of the `WHERE`, in the order written.
    let left: Vec<&Expr> = terms.iter().enumerate().filter(|(n, _)| !used.contains(n)).map(|(_, t)| *t).collect();
    let filter = left.into_iter().cloned().reduce(|a, b| Expr::And(Box::new(a), Box::new(b)));

    let order = match &access {
        Access::Lookups { values, .. } if values.len() > 1 && !q.order.is_empty() => OrderPlan::Sorted(q.order.clone()),
        Access::InOrder { desc: true, .. } => OrderPlan::Reversed,
        Access::InOrder { .. } => OrderPlan::AsRead,
        _ => match q.order.as_slice() {
            [] => OrderPlan::AsRead,
            [o] if read_fields.first().is_some_and(|f| *f == o.field.name.text) && own(&o.field) => {
                if o.desc {
                    OrderPlan::Reversed
                } else {
                    OrderPlan::AsRead
                }
            }
            items => OrderPlan::Sorted(items.to_vec()),
        },
    };

    // Each join links its model with one already in the query.
    let mut joined = vec![from];
    let mut joins = Vec::new();
    for j in &q.joins {
        let p = join(j, &joined, models)?;
        joined.push(model(models, &p.model, j.model.at())?);
        joins.push(p);
    }

    // A query that says what it wants, but may read every row to find it.
    let reads_all = matches!(access, Access::Full | Access::InOrder { .. });
    let warning = if q.use_index.is_none() && reads_all && (filter.is_some() || (q.limit.is_some() && matches!(order, OrderPlan::Sorted(_)))) {
        let advice = terms.iter().flat_map(|t| t.fields()).chain(q.order.iter().map(|o| &o.field)).find(|f| own(f)).map(|f| f.name.text.clone());
        let at = q.filter.as_ref().map(|(at, _)| *at).or(q.limit.as_ref().map(|(at, _)| *at)).unwrap_or_default();
        // An optional index leaves out the rows without a value, so it's read only for a query
        // that leaves them out too.
        let optional = |f: &str| from.indexes.iter().any(|i| i.optional && matches!(&i.on, IndexOn::Fields(fs) if fs.first().is_some_and(|first| first == f)));
        let message = match advice {
            Some(f) if from.is_own(&f) => {
                let of = from.view.as_ref().map_or("", |v| v.of.as_str());
                format!("this reads every {of}: `{f}` is worked out for each as it's read, so no index finds it. Add a term on one of {of}'s keys, or allow it with `#[allow(deprecated)]`")
            }
            Some(f) if optional(&f) => format!("this reads every {}: `{f}`'s index leaves out the rows where it's `None`, so it's read only with `{f} IS NOT NULL` in the `WHERE`. Add that, or allow it with `#[allow(deprecated)]`", from.name),
            Some(f) => format!("this reads every {}: no term uses a key. Add `#[index]` to `{f}`, or allow it with `#[allow(deprecated)]`", from.name),
            None => format!("this reads every {}: no term uses a key. Allow it with `#[allow(deprecated)]`", from.name),
        };
        Some(Warning { message, at })
    } else {
        None
    };

    Ok(Plan { model: from.name.clone(), access, filter, order, limit: q.limit.as_ref().map(|(_, c)| c.clone()), joins, warning, aggregate })
}

/// A grouped query, or one `SUM`, `MIN` or `MAX`: read from kept counts, sums and keys, never
/// from rows, so any term that would need them is refused.
fn plan_aggregate(q: &Query, from: &ModelInfo, items: &[Item]) -> Result<Plan, QueryError> {
    let terms: Vec<&Expr> = q.filter.as_ref().map_or_else(Vec::new, |(_, e)| e.and_terms());
    let forced = match &q.use_index {
        Some(n) => Some(from.indexes.iter().find(|i| i.name == n.text).ok_or_else(|| QueryError::new(format!("{} has no index called `{}`", from.name, n.text), n.at))?),
        None => None,
    };
    let index_fields = |i: &IndexInfo| -> Vec<String> {
        match &i.on {
            IndexOn::Fields(f) => f.clone(),
            IndexOn::Function => vec![i.name.clone()],
        }
    };
    let plan = |access, order, warning, aggregate| Plan { model: from.name.clone(), access, filter: None, order, limit: q.limit.as_ref().map(|(_, c)| c.clone()), joins: Vec::new(), warning, aggregate: Some(aggregate) };

    if let Some((group_at, group)) = &q.group {
        let names: Vec<String> = group.iter().map(|f| f.name.text.clone()).collect();
        let listed = || names.iter().map(|n| format!("`{n}`")).collect::<Vec<_>>().join(", ");
        let index = match forced {
            Some(i) if index_fields(i) == names => i,
            Some(i) => return Err(QueryError::new(format!("`USE INDEX ({})` groups by its key, so `GROUP BY` it: `GROUP BY {}`", i.name, index_fields(i).join(", ")), *group_at)),
            None => match from.indexes.iter().find(|i| i.on == IndexOn::Fields(names.clone())) {
                Some(i) => i,
                None if from.primary_key == names => return Err(QueryError::new(format!("{} is {}'s primary key, so each group would be one row: read the rows", listed(), from.name), *group_at)),
                None if names.len() == 1 => return Err(QueryError::new(format!("`GROUP BY {}` needs an index on `{}`, whose kept counts are the groups: add `#[index]` to it", names[0], names[0]), *group_at)),
                None => return Err(QueryError::new(format!("`GROUP BY {}` needs an index on ({}) in that order, whose kept counts are the groups", names.join(", "), listed()), *group_at)),
            },
        };
        let access = whole_way(KeyRef::Index(index.name.clone()), &names, index.optional, &terms).map_err(|n| {
            QueryError::new(format!("a grouped query's `WHERE` can only narrow its groups, with terms on index `{}`'s key: `{}` would need the rows", index.name, super::explain::expr(terms[n])), term_at(terms[n]))
        })?;
        let mut out = Vec::new();
        for i in items {
            out.push(match i.agg {
                None => GroupItem::Part(names.iter().position(|n| *n == i.field.name.text).expect("checked: grouped")),
                Some(Agg::Count) => GroupItem::Count,
                Some(Agg::Sum) => GroupItem::Sum(group_sum(from, &i.field, &index.name, i.at)?),
                Some(Agg::Min | Agg::Max) => unreachable!("refused in parsing"),
            });
        }
        for o in q.order.iter().filter(|o| o.agg == Some(Agg::Sum)) {
            group_sum(from, &o.field, &index.name, o.field.at())?;
        }
        // Groups come in key order: an `ORDER BY` of the key's first parts, ascending, is that.
        let as_read = q.order.len() <= names.len() && q.order.iter().zip(&names).all(|(o, n)| o.agg.is_none() && !o.desc && o.field.name.text == *n);
        let order = if as_read { OrderPlan::AsRead } else { OrderPlan::Sorted(q.order.clone()) };
        let warning = match (&order, &q.limit) {
            (OrderPlan::Sorted(_), Some((at, c))) => Some(Warning {
                message: format!(
                    "this reads every group of index `{}`{} to sort them, then keeps {}. Allow it with `#[allow(deprecated)]`",
                    index.name,
                    if terms.is_empty() { "" } else { " in the `WHERE`'s range" },
                    super::explain::count(c)
                ),
                at: *at,
            }),
            _ => None,
        };
        return Ok(plan(access, order, warning, Aggregate::Groups { index: index.name.clone(), items: out }));
    }

    // One value.
    let item = &items[0];
    let f = &item.field.name.text;
    match item.agg {
        Some(Agg::Sum) => {
            let sums: Vec<&SumInfo> = from.sums.iter().filter(|s| s.field.as_ref() == Some(f)).collect();
            if sums.is_empty() {
                return Err(QueryError::new(format!("`SUM({f})` adds up a kept sum of `{f}`, and {} has none: add `#[sum]` to `{f}`", from.name), item.at));
            }
            // One total over the model, with no `WHERE`.
            if terms.is_empty()
                && forced.is_none()
                && let Some(s) = sums.iter().find(|s| s.by.is_none())
            {
                return Ok(plan(Access::Full, OrderPlan::AsRead, None, Aggregate::Sum { sum: s.name.clone() }));
            }
            // Else a sum by an index, over the keys the `WHERE` gives: one group's total if
            // one can be, then the sum by the index of fewest fields, then by name (so neither
            // the order sums are declared in nor the order the console lists them matters).
            let mut first_unused = None;
            let mut found = Vec::new();
            for s in &sums {
                let Some(i) = s.by.as_ref().and_then(|b| from.indexes.iter().find(|i| i.name == *b)) else { continue };
                if forced.is_some_and(|f| f.name != i.name) {
                    continue;
                }
                let fields = index_fields(i);
                match whole_way(KeyRef::Index(i.name.clone()), &fields, i.optional, &terms) {
                    Ok(access) => {
                        let one = matches!(&access, Access::Range { range, .. } if range.eq.len() == fields.len());
                        found.push(((!one, fields.len(), s.name.clone()), access));
                    }
                    Err(n) => first_unused = first_unused.or(Some(n)),
                }
            }
            if let Some(((_, _, sum), access)) = found.into_iter().min_by(|a, b| a.0.cmp(&b.0)) {
                return Ok(plan(access, OrderPlan::AsRead, None, Aggregate::Sum { sum }));
            }
            let n = first_unused.unwrap_or(0);
            let on = terms.get(n).and_then(|t| t.fields().first().map(|f| f.name.text.clone()));
            let advice = match on {
                Some(g) => format!(": add `#[sum(by = {g})]` to `{f}` (with an index on `{g}`)"),
                None => String::new(),
            };
            Err(QueryError::new(format!("`SUM({f})` with this `WHERE` needs a sum of `{f}` kept for each key of an index the `WHERE` narrows{advice}"), terms.get(n).map_or(item.at, |t| term_at(t))))
        }
        Some(a @ (Agg::Min | Agg::Max)) => {
            let max = a == Agg::Max;
            let mut keys: Vec<(KeyRef, Vec<String>, bool)> = Vec::new();
            if forced.is_none() && from.primary_key == [f.clone()] {
                keys.push((KeyRef::PrimaryKey, from.primary_key.clone(), false));
            }
            for i in from.indexes.iter().filter(|i| index_fields(i) == [f.clone()] && forced.is_none_or(|x| x.name == i.name)) {
                keys.push((KeyRef::Index(i.name.clone()), index_fields(i), i.optional));
            }
            if keys.is_empty() {
                return Err(QueryError::new(format!("`{}({f})` reads the first or last key of an index on `{f}`, and {} has none: add `#[index]` to `{f}`", a.text(), from.name), item.at));
            }
            let mut first_unused = None;
            for (key, fields, optional) in keys {
                match whole_way(key, &fields, optional, &terms) {
                    Ok(access) => return Ok(plan(access, OrderPlan::AsRead, None, Aggregate::End { max })),
                    Err(n) => first_unused = first_unused.or(Some(n)),
                }
            }
            let t = terms[first_unused.expect("a key failed only for a term")];
            Err(QueryError::new(format!("`{}({f})`'s `WHERE` can only narrow `{f}`: `{}` would need the rows", a.text(), super::explain::expr(t)), term_at(t)))
        }
        Some(Agg::Count) | None => unreachable!("planned as rows, or refused in parsing"),
    }
}

/// The sum of `field` kept for each key of `index`: its name.
fn group_sum(from: &ModelInfo, field: &FieldRef, index: &str, at: Span) -> Result<String, QueryError> {
    let f = &field.name.text;
    from.sums.iter().find(|s| s.field.as_ref() == Some(f) && s.by.as_deref() == Some(index)).map(|s| s.name.clone()).ok_or_else(|| {
        QueryError::new(format!("`SUM({f})` for each group of index `{index}` needs a sum of `{f}` kept by it: add `#[sum(by = {index})]` to `{f}`"), at)
    })
}

/// Where a term is, for an error: its first field.
fn term_at(t: &Expr) -> Span {
    t.fields().first().map_or_else(Span::default, |f| f.at())
}

/// The way of reading key `key` (made of `fields`) that uses every term, or the position of
/// the first term it can't use. An optional index holds no `None`, which is what a kept count
/// or key leaves out anyway, so `IS NOT NULL` on its field is used, and needn't be written.
fn whole_way(key: KeyRef, fields: &[String], optional: bool, terms: &[&Expr]) -> Result<Access, usize> {
    let not_null = |t: &Expr| optional && matches!(t, Expr::IsNull { field, not: true } if field.name.text == fields[0]);
    let kept: Vec<(usize, &Expr)> = terms.iter().enumerate().filter(|(_, t)| !not_null(t)).map(|(n, t)| (n, *t)).collect();
    let rest: Vec<&Expr> = kept.iter().map(|(_, t)| *t).collect();
    let c = Candidate { key: key.clone(), fields, unique: false, optional: false };
    let own = |_: &FieldRef| true;
    let Some(w) = way(&c, &rest, &own) else {
        return match kept.first() {
            Some((n, _)) => Err(*n),
            None => Ok(Access::Range { key, range: KeyRange::default() }),
        };
    };
    if let Some((n, _)) = kept.iter().enumerate().find(|(m, _)| !w.used.contains(m)).map(|(_, k)| *k) {
        return Err(n);
    }
    Ok(w.access)
}

/// The parts of a key read in order once `fixed` of them are fixed: the rest of it, then the
/// primary key (an index's rows under one key are in primary-key order).
fn next_parts(fields: &[String], fixed: usize, primary_key: &[String]) -> Vec<String> {
    if fixed == usize::MAX {
        return Vec::new();
    }
    let mut v: Vec<String> = fields.iter().skip(fixed).cloned().collect();
    v.extend(primary_key.iter().cloned());
    v
}

/// How candidate `c` can be read, given the `AND` terms: `=` on its first parts, then one
/// range (or `IN`, or a prefix) on the next.
fn way<'a>(c: &'a Candidate<'a>, terms: &[&Expr], own: &dyn Fn(&FieldRef) -> bool) -> Option<Way<'a>> {
    let on = |t: &Expr, part: &str| -> bool { t.fields().first().is_some_and(|f| own(f) && f.name.text == part) && t.fields().len() == 1 };
    let mut range = KeyRange::default();
    let mut used = Vec::new();
    for part in c.fields {
        let eq = terms.iter().position(|t| on(t, part) && eq_value(t).is_some());
        match eq {
            Some(n) => {
                range.eq.push(eq_value(terms[n]).expect("found as one"));
                used.push(n);
            }
            None => {
                // The next part: `IN`, or bounds, or a prefix.
                if let Some(n) = terms.iter().position(|t| on(t, part) && matches!(t, Expr::In { .. } | Expr::InHole { .. })) {
                    let values = match terms[n] {
                        Expr::In { values, .. } => dedup(values),
                        Expr::InHole { hole, .. } => vec![hole.clone()],
                        _ => unreachable!(),
                    };
                    used.push(n);
                    let fixed = range.eq.len() + 1;
                    return Some(Way { access: Access::Lookups { key: c.key.clone(), eq: range.eq, values }, used, fixed, candidate: c });
                }
                let mut bounded = false;
                for (n, t) in terms.iter().enumerate() {
                    if !on(t, part) {
                        continue;
                    }
                    let took = match t {
                        Expr::Cmp { op: CmpOp::Gt | CmpOp::Ge, value, .. } if range.from.is_none() => {
                            range.from = Some((value.clone(), matches!(t, Expr::Cmp { op: CmpOp::Ge, .. })));
                            true
                        }
                        // An optional index has no `None` rows, which `<` wants (`None` is below
                        // every `Some`): filter instead.
                        Expr::Cmp { op: CmpOp::Lt | CmpOp::Le, value, .. } if range.to.is_none() && !c.optional => {
                            range.to = Some((value.clone(), matches!(t, Expr::Cmp { op: CmpOp::Le, .. })));
                            true
                        }
                        Expr::Between { low, high, .. } if range.from.is_none() && range.to.is_none() => {
                            range.from = Some((low.clone(), true));
                            range.to = Some((high.clone(), true));
                            true
                        }
                        Expr::Like { prefix, .. } if range.prefix.is_none() && range.from.is_none() && range.to.is_none() => {
                            range.prefix = Some(prefix.clone());
                            true
                        }
                        Expr::IsNull { not: true, .. } if c.optional => true,
                        _ => false,
                    };
                    if took {
                        used.push(n);
                        bounded = true;
                    }
                }
                let fixed = range.eq.len() + bounded as usize;
                if used.is_empty() {
                    return None;
                }
                return Some(Way { access: Access::Range { key: c.key.clone(), range }, used, fixed, candidate: c });
            }
        }
    }
    if used.is_empty() {
        return None;
    }
    let fixed = range.eq.len();
    Some(Way { access: Access::Range { key: c.key.clone(), range }, used, fixed, candidate: c })
}

/// The value a term fixes its field to: `x = v`, or a bool field by itself (`TRUE`).
fn eq_value(t: &Expr) -> Option<Value> {
    match t {
        Expr::Cmp { op: CmpOp::Eq, value, .. } => Some(value.clone()),
        Expr::Field(f) => Some(Value::Literal(Literal::Bool(true), f.at())),
        _ => None,
    }
}

/// The distinct values, by what they say (each literal once; holes are distinct).
fn dedup(values: &[Value]) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    for v in values {
        let same = |o: &Value| match (o, v) {
            (Value::Literal(a, _), Value::Literal(b, _)) => a == b,
            (Value::Hole { index: a, .. }, Value::Hole { index: b, .. }) => a == b,
            _ => false,
        };
        if !out.iter().any(same) {
            out.push(v.clone());
        }
    }
    out
}

/// With no term on a key: an `ORDER BY` on one is read in that order (an optional index only
/// with `IS NOT NULL`, which it then uses).
fn in_order(q: &Query, candidates: &[Candidate], terms: &[&Expr], own: &dyn Fn(&FieldRef) -> bool) -> Option<(Access, Vec<usize>, Vec<String>)> {
    let first = q.order.first().filter(|o| own(&o.field))?;
    let c = candidates.iter().find(|c| c.fields.first().is_some_and(|f| *f == first.field.name.text))?;
    let mut used = Vec::new();
    if c.optional {
        let n = terms.iter().position(|t| matches!(t, Expr::IsNull { field, not: true } if own(field) && field.name.text == first.field.name.text))?;
        used.push(n);
    }
    // Only a single `ORDER BY` streams; more are sorted, and reading in order gains nothing.
    if q.order.len() > 1 {
        return None;
    }
    Some((Access::InOrder { key: c.key.clone(), desc: first.desc }, used, c.fields.to_vec()))
}

/// Every field the query names is one of its model's (or, with `USE INDEX`, the index's name).
fn check_fields(q: &Query, from: &ModelInfo, models: &[ModelInfo]) -> Result<(), QueryError> {
    let mut joined = vec![from];
    for j in &q.joins {
        joined.push(model(models, j.model.name(), j.model.at())?);
    }
    let mut fields: Vec<&FieldRef> = Vec::new();
    match &q.projection {
        Projection::Fields(fs) => fields.extend(fs),
        Projection::Aggregates(items) => fields.extend(items.iter().map(|i| &i.field)),
        Projection::All => {}
    }
    if let Some((_, e)) = &q.filter {
        fields.extend(e.fields());
    }
    if let Some((_, g)) = &q.group {
        fields.extend(g);
    }
    fields.extend(q.order.iter().map(|o| &o.field));
    for f in fields.into_iter().filter(|f| f.name.text != "*") {
        let m = match &f.model {
            Some(m) => *joined.iter().find(|j| j.name == m.text).ok_or_else(|| QueryError::new(format!("`{}` isn't a model of this query", m.text), m.at))?,
            None => from,
        };
        let is_index_name = q.use_index.as_ref().is_some_and(|n| n.text == f.name.text) && std::ptr::eq(m, from);
        if !is_index_name && !m.fields.iter().any(|x| x.name == f.name.text) {
            return Err(QueryError::new(format!("{} has no field `{}`", m.name, f.name.text), f.name.at));
        }
    }
    Ok(())
}

/// A view is read for its rows: it can't be joined, or added up.
fn check_views(q: &Query, from: &ModelInfo, models: &[ModelInfo]) -> Result<(), QueryError> {
    for j in &q.joins {
        for (m, at) in [(from, q.from.at()), (model(models, j.model.name(), j.model.at())?, j.model.at())] {
            if let Some(v) = &m.view {
                return Err(QueryError::new(format!("{} is a view, and a view can't be joined: join {}, whose rows `tx.view_each::<{}>(..)` makes into views", m.name, v.of, m.name), at));
            }
        }
    }
    let adds_up = match &q.projection {
        Projection::Aggregates(items) => items.iter().find(|i| i.agg != Some(Agg::Count)).map(|i| i.at),
        _ => None,
    };
    if let (Some(v), Some(at)) = (&from.view, adds_up.or(q.group.as_ref().map(|(at, _)| *at))) {
        return Err(QueryError::new(format!("{} is a view, whose rows can be read and counted, but not added up or grouped: use {}", from.name, v.of), at));
    }
    Ok(())
}

/// How a join looks up its model: by its primary key, or by an index of one field. `joined`:
/// the models already in the query, the `FROM` model first.
fn join(j: &super::parse::Join, joined: &[&ModelInfo], models: &[ModelInfo]) -> Result<JoinPlan, QueryError> {
    let target = model(models, j.model.name(), j.model.at())?;
    if joined.iter().any(|m| m.name == target.name) {
        return Err(QueryError::new(format!("{} is already in this query: a model can be in it only once", target.name), j.model.at()));
    }
    let linked;
    let (left, right) = match &j.on {
        Some((l, r)) => (l, r),
        None => {
            linked = linking(j, target, joined)?;
            (&linked.0, &linked.1)
        }
    };
    // Which side is the joined model's.
    let (to, from) = match (&left.model, &right.model) {
        (_, Some(r)) if r.text == target.name => (right, left),
        (Some(l), _) if l.text == target.name => (left, right),
        _ => return Err(QueryError::new(format!("one side of `ON` must be a field of {}", target.name), j.at)),
    };
    let source_name = from.model.as_ref().map_or(joined[0].name.as_str(), |m| m.text.as_str());
    let Some(source) = joined.iter().copied().find(|m| m.name == source_name) else {
        return Err(QueryError::new(format!("`{source_name}` isn't in the query before {}: join it first", target.name), from.at()));
    };
    for (m, f) in [(target, to), (source, from)] {
        if !m.fields.iter().any(|x| x.name == f.name.text) {
            return Err(QueryError::new(format!("{} has no field `{}`", m.name, f.name.text), f.name.at));
        }
    }
    let kind = &source.fields.iter().find(|x| x.name == from.name.text).expect("checked").kind;
    if *kind == FieldKind::HoldsReferences {
        return Err(QueryError::new(
            format!("`{}` holds its references inside a list or struct, which a join can't follow: use `tx.follow` for each, or `tx.belonging_to` from the other side", from.text()),
            from.at(),
        ));
    }
    let by = if target.primary_key.len() == 1 && target.primary_key[0] == to.name.text {
        JoinBy::Get
    } else if let Some(i) = target.indexes.iter().find(|i| i.on == IndexOn::Fields(vec![to.name.text.clone()])) {
        JoinBy::AllBy(i.name.clone())
    } else {
        return Err(QueryError::new(format!("{} has no key on `{}`, so a join would read every {} for each row: join on its primary key, or add `#[index]` to `{}`", target.name, to.name.text, target.name, to.name.text), to.at()));
    };
    Ok(JoinPlan { model: target.name.clone(), from: from.clone(), to: to.clone(), by })
}

/// The `ON` a join without one means: the one top-level reference between the joined model
/// and a model already in the query, either way (`Order.customer = User.id` for
/// `FROM Order JOIN User`, and for `FROM User JOIN Order`). Field names never count.
fn linking(j: &super::parse::Join, target: &ModelInfo, joined: &[&ModelInfo]) -> Result<(FieldRef, FieldRef), QueryError> {
    let at = j.model.at();
    let named = |model: &str, field: &str| FieldRef { model: Some(Name { text: model.to_string(), at }), name: Name { text: field.to_string(), at } };
    let refers = |from: &ModelInfo, to: &ModelInfo| -> Vec<String> { from.fields.iter().filter(|f| f.kind == FieldKind::Reference { target: to.name.clone() }).map(|f| f.name.clone()).collect() };
    let mut found = Vec::new();
    for s in joined {
        if let [pk] = target.primary_key.as_slice() {
            found.extend(refers(s, target).into_iter().map(|f| (named(&s.name, &f), named(&target.name, pk))));
        }
        if let [pk] = s.primary_key.as_slice() {
            found.extend(refers(target, s).into_iter().map(|f| (named(&s.name, pk), named(&target.name, &f))));
        }
    }
    let on = |(l, r): &(FieldRef, FieldRef)| format!("`ON {} = {}`", l.text(), r.text());
    match found.len() {
        1 => Ok(found.remove(0)),
        0 => {
            let names: Vec<&str> = joined.iter().map(|m| m.name.as_str()).collect();
            Err(QueryError::new(format!("no reference links {} with {}, so say how to join it: `JOIN {} ON ..`", target.name, names.join(" or "), target.name), j.at))
        }
        n => Err(QueryError::new(format!("{n} references link {} with this query, so say which, with `ON`: {}", target.name, found.iter().map(on).collect::<Vec<_>>().join(" or ")), j.at)),
    }
}

/// The smallest string after every string that starts with `prefix` (`None`: there is none):
/// the end of `LIKE "prefix%"`'s range. Strings sort as their UTF-8 bytes, which is the order
/// of their characters.
pub fn prefix_end(prefix: &str) -> Option<String> {
    let mut chars: Vec<char> = prefix.chars().collect();
    while let Some(c) = chars.pop() {
        let next = (c as u32 + 1..=char::MAX as u32).find_map(char::from_u32);
        if let Some(next) = next {
            chars.push(next);
            return Some(chars.into_iter().collect());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pure::explain::explain;
    use crate::pure::lexer::lex;
    use crate::pure::parse::{parse, Dialect};

    fn field(name: &str) -> FieldInfo {
        FieldInfo { name: name.into(), optional: false, kind: FieldKind::Plain }
    }

    fn index(name: &str, fields: &[&str]) -> IndexInfo {
        IndexInfo { name: name.into(), on: IndexOn::Fields(fields.iter().map(|f| f.to_string()).collect()), unique: false, optional: false }
    }

    fn sum(name: &str, field: Option<&str>, by: Option<&str>) -> SumInfo {
        SumInfo { name: name.into(), field: field.map(Into::into), by: by.map(Into::into) }
    }

    /// The shop's models, as the planner sees them.
    fn models() -> Vec<ModelInfo> {
        vec![
            ModelInfo {
                name: "Product".into(),
                primary_key: vec!["id".into()],
                fields: ["id", "code", "name", "price_pence", "stock", "discontinued", "email"].map(field).into_iter().chain([FieldInfo { name: "added_at".into(), optional: true, kind: FieldKind::Plain }]).collect(),
                indexes: vec![
                    IndexInfo { unique: true, ..index("code", &["code"]) },
                    index("stock", &["stock"]),
                    IndexInfo { optional: true, ..index("added_at", &["added_at"]) },
                    IndexInfo { name: "on_sale".into(), on: IndexOn::Function, unique: false, optional: true },
                    // Made by a function, but called after a field: never chosen for it.
                    IndexInfo { name: "email".into(), on: IndexOn::Function, unique: false, optional: false },
                ],
                sums: vec![sum("stock", Some("stock"), None)],
                view: None,
            },
            ModelInfo {
                name: "Order".into(),
                primary_key: vec!["id".into()],
                fields: vec![
                    field("id"),
                    FieldInfo { name: "customer".into(), optional: false, kind: FieldKind::Reference { target: "User".into() } },
                    FieldInfo { name: "lines".into(), optional: false, kind: FieldKind::HoldsReferences },
                    field("total_pence"),
                    field("placed_on"),
                    field("note"),
                ],
                indexes: vec![index("customer", &["customer"]), index("customer_placed_on", &["customer", "placed_on"]), index("placed_on", &["placed_on"])],
                sums: vec![
                    sum("total_pence", Some("total_pence"), None),
                    sum("total_pence_by_customer", Some("total_pence"), Some("customer")),
                    sum("total_pence_by_placed_on", Some("total_pence"), Some("placed_on")),
                    sum("spent", Some("total_pence"), Some("customer_placed_on")),
                    sum("with_tips", None, Some("customer")),
                ],
                view: None,
            },
            ModelInfo {
                name: "User".into(),
                primary_key: vec!["id".into()],
                fields: ["id", "name", "admin", "email"].map(field).to_vec(),
                indexes: vec![IndexInfo { unique: true, ..index("email", &["email"]) }],
                sums: vec![],
                view: None,
            },
            // Two references to User, and one to Order.
            ModelInfo {
                name: "Delivery".into(),
                primary_key: vec!["id".into()],
                fields: vec![
                    field("id"),
                    FieldInfo { name: "order".into(), optional: false, kind: FieldKind::Reference { target: "Order".into() } },
                    FieldInfo { name: "packed_by".into(), optional: false, kind: FieldKind::Reference { target: "User".into() } },
                    FieldInfo { name: "signed_by".into(), optional: true, kind: FieldKind::Reference { target: "User".into() } },
                ],
                indexes: vec![index("order", &["order"]), index("packed_by", &["packed_by"]), IndexInfo { optional: true, ..index("signed_by", &["signed_by"]) }],
                sums: vec![],
                view: None,
            },
        ]
    }

    /// Those, with a view of Product, and a line keyed by its order and its product.
    fn with_views() -> Vec<ModelInfo> {
        let mut all = models();
        let product = all[0].clone();
        let own = vec!["held".to_string(), "available".to_string()];
        let fields = product.fields.iter().cloned().chain(own.iter().map(|f| field(f))).collect();
        all.push(ModelInfo { name: "Stocked".into(), fields, view: Some(ViewInfo { of: "Product".into(), own }), ..product });
        all.push(ModelInfo {
            name: "OrderLine".into(),
            primary_key: vec!["order".into(), "product".into()],
            fields: vec![
                FieldInfo { name: "order".into(), optional: false, kind: FieldKind::Reference { target: "Order".into() } },
                FieldInfo { name: "product".into(), optional: false, kind: FieldKind::Reference { target: "Product".into() } },
                field("quantity"),
            ],
            indexes: vec![index("order", &["order"]), index("product", &["product"])],
            sums: vec![],
            view: None,
        });
        all
    }

    fn viewed(text: &str) -> Result<Plan, QueryError> {
        plan(&parse(&lex(text).unwrap(), Dialect::Console).unwrap(), &with_views())
    }

    #[test]
    fn a_view_is_read_by_its_models_keys_and_filtered_by_its_own_fields() {
        let p = viewed("FROM Stocked WHERE stock <= 5 AND available = 0").unwrap();
        assert_eq!(explain(&p), "index stock <= 5; filter available = 0");
        assert!(p.warning.is_none());
        // No index can find a value worked out as it's read, so there's none to add.
        let w = viewed("FROM Stocked WHERE available = 0").unwrap().warning.unwrap();
        assert!(w.message.contains("reads every Product") && w.message.contains("no index finds it") && !w.message.contains("#[index]"), "{}", w.message);
        assert!(viewed("SELECT COUNT(*) FROM Stocked").unwrap().counted_by_key());
        let refused = |q: &str| viewed(q).unwrap_err().message;
        for q in ["SELECT SUM(stock) FROM Stocked", "SELECT stock, COUNT(*) FROM Stocked GROUP BY stock", "SELECT MAX(stock) FROM Stocked"] {
            assert!(refused(q).contains("not added up or grouped: use Product"), "{q}: {}", refused(q));
        }
        for q in ["FROM OrderLine JOIN Stocked", "FROM Stocked JOIN OrderLine"] {
            assert!(refused(q).contains("join Product, whose rows `tx.view_each::<Stocked>(..)`"), "{q}: {}", refused(q));
        }
    }

    #[test]
    fn a_key_of_several_fields_is_read_by_its_first_ones() {
        let explained = |q: &str| explain(&viewed(q).unwrap());
        assert_eq!(explained("FROM OrderLine WHERE order = 1"), "primary key = 1");
        assert_eq!(explained("FROM OrderLine WHERE order = 1 AND product = 2"), "primary key = 1, = 2");
        assert_eq!(explained("FROM OrderLine WHERE product = 2"), "index product = 2");
        assert_eq!(explained("FROM OrderLine JOIN Product WHERE OrderLine.order = 1"), "primary key = 1; join Product by its primary key on OrderLine.product = Product.id");
        assert_eq!(explained("FROM Order JOIN OrderLine WHERE Order.id = 1"), "primary key = 1; join OrderLine by index order on Order.id = OrderLine.order");
    }

    fn planned(text: &str) -> Result<Plan, QueryError> {
        plan(&parse(&lex(text).unwrap(), Dialect::Console).unwrap(), &models())
    }

    fn explained(text: &str) -> String {
        explain(&planned(text).unwrap())
    }

    #[test]
    fn a_prefix_ends_where_its_last_character_that_can_grow_does() {
        assert_eq!(prefix_end("abc").as_deref(), Some("abd"));
        assert_eq!(prefix_end("a\u{10FFFF}").as_deref(), Some("b"));
        assert_eq!(prefix_end("\u{D7FF}").as_deref(), Some("\u{E000}"), "past the surrogates");
        assert_eq!(prefix_end(""), None);
        assert_eq!(prefix_end("\u{10FFFF}"), None);
    }

    #[test]
    fn a_term_on_a_key_reads_one_range_of_it_and_the_rest_filters() {
        assert_eq!(explained("FROM Product WHERE stock <= 5 AND NOT discontinued"), "index stock <= 5; filter NOT discontinued");
        assert_eq!(explained("FROM Product WHERE id = 7"), "primary key = 7");
        assert_eq!(explained("FROM Product WHERE stock BETWEEN 2 AND 5"), "index stock BETWEEN 2 AND 5");
        assert_eq!(explained("FROM Product WHERE stock > 2 AND stock < 9"), "index stock > 2 AND < 9");
        assert_eq!(explained(r#"FROM Product WHERE code LIKE "brown%""#), r#"index code LIKE "brown%""#);
        assert_eq!(explained(r#"FROM Product WHERE code IN ("a", "b", "a")"#), r#"look up index code IN ("a", "b")"#);
        // Several fields: `=` on the first, then a range on the next.
        assert_eq!(explained("FROM Order WHERE customer = 3 AND placed_on >= 10"), "index customer_placed_on = 3, >= 10");
        // An `OR` can't be one range: it filters.
        assert!(planned("FROM Product WHERE stock < 3 OR discontinued").unwrap().warning.is_some());
    }

    #[test]
    fn the_primary_key_wins_then_a_unique_index_then_the_most_fixed_then_the_first_written() {
        assert_eq!(explained(r#"FROM Product WHERE stock = 1 AND code = "a" AND id = 2"#), r#"primary key = 2; filter stock = 1 AND code = "a""#);
        assert_eq!(explained(r#"FROM Product WHERE stock = 1 AND code = "a""#), r#"index code = "a"; filter stock = 1"#);
        assert_eq!(explained("FROM Order WHERE placed_on = 4 AND customer = 3"), "index customer_placed_on = 3, = 4");
        assert_eq!(explained("FROM Order WHERE placed_on > 4 AND customer > 3"), "index placed_on > 4; filter customer > 3");
    }

    #[test]
    fn an_index_made_by_a_function_is_read_only_when_named() {
        assert!(planned(r#"FROM Product WHERE email = "a@b""#).unwrap().access == Access::Full, "not the `email` index, which holds other keys");
        assert_eq!(explained("FROM Product USE INDEX (on_sale) LIMIT 20"), "index on_sale (all); limit 20");
        assert_eq!(explained("FROM Product USE INDEX (on_sale) WHERE on_sale >= 100 AND stock > 0"), "index on_sale >= 100; filter stock > 0");
        let e = planned(r#"FROM Product USE INDEX (email) WHERE email = "a""#).unwrap_err();
        assert!(e.message.contains("another name"), "{e}");
        assert!(planned("FROM Product USE INDEX (nope)").unwrap_err().message.contains("no index called `nope`"));
    }

    #[test]
    fn an_optional_index_is_read_only_where_its_missing_rows_cant_be_wanted() {
        assert_eq!(explained("FROM Product WHERE added_at >= 5"), "index added_at >= 5");
        assert_eq!(explained("FROM Product WHERE added_at IS NOT NULL"), "index added_at (all)");
        // `None` is below every `Some`, so `<` wants the rows the index leaves out.
        let p = planned("FROM Product WHERE added_at < 5").unwrap();
        assert_eq!(p.access, Access::Full);
        assert!(planned("FROM Product WHERE added_at IS NULL").unwrap().access == Access::Full);
        // Read in its order only when the query wants no `None`.
        assert_eq!(explained("FROM Product ORDER BY added_at LIMIT 3"), "every row; sort by added_at; limit 3");
        assert_eq!(explained("FROM Product WHERE added_at IS NOT NULL ORDER BY added_at DESC LIMIT 3"), "index added_at (all), reversed; limit 3");
    }

    #[test]
    fn order_by_streams_when_it_is_the_order_read_and_sorts_otherwise() {
        assert_eq!(explained("FROM Product ORDER BY stock LIMIT 5"), "index stock, in order; limit 5");
        assert_eq!(explained("FROM Product ORDER BY id DESC LIMIT 5"), "primary key, in order, reversed; limit 5");
        // Under one key of an index, rows come in primary-key order.
        assert_eq!(explained("FROM Order WHERE customer = 3 ORDER BY id DESC LIMIT 20"), "index customer = 3, reversed; limit 20");
        assert_eq!(explained("FROM Order WHERE customer = 3 ORDER BY placed_on"), "index customer = 3; sort by placed_on");
        assert_eq!(explained("FROM Order WHERE customer = 3 AND placed_on >= 1 ORDER BY placed_on DESC"), "index customer_placed_on = 3, >= 1, reversed");
        assert_eq!(explained("FROM Product ORDER BY name"), "every row; sort by name");
        assert_eq!(explained("FROM Product ORDER BY stock, name"), "every row; sort by stock, name");
    }

    #[test]
    fn a_query_that_may_read_every_row_warns_unless_it_says_so() {
        let w = planned("FROM User WHERE admin").unwrap().warning.unwrap();
        assert_eq!(w.message, "this reads every User: no term uses a key. Add `#[index]` to `admin`, or allow it with `#[allow(deprecated)]`");
        assert_eq!(w.at, Span::new(10, 15));
        assert!(planned("FROM Product ORDER BY name LIMIT 5").unwrap().warning.is_some(), "a LIMIT that doesn't limit the reading");
        let w = planned("FROM Product ORDER BY added_at DESC LIMIT 5").unwrap().warning.unwrap();
        assert_eq!(w.message, "this reads every Product: `added_at`'s index leaves out the rows where it's `None`, so it's read only with `added_at IS NOT NULL` in the `WHERE`. Add that, or allow it with `#[allow(deprecated)]`");
        assert_eq!(explained("FROM Product WHERE added_at IS NOT NULL ORDER BY added_at DESC LIMIT 5"), "index added_at (all), reversed; limit 5");
        // Plainly every row, or said with `USE INDEX`, or limited by reading in order.
        for quiet in ["FROM User", "FROM Product ORDER BY name", "FROM Product LIMIT 5", "FROM Product ORDER BY stock LIMIT 5", "FROM Product USE INDEX (on_sale) WHERE stock > 0", "FROM Product WHERE stock < 3 AND name = \"x\""] {
            assert_eq!(planned(quiet).unwrap().warning, None, "{quiet}");
        }
    }

    #[test]
    fn counts_and_batches_follow_the_plan() {
        assert!(planned("FROM Order").unwrap().counted_by_key());
        assert!(planned("FROM Order WHERE customer = 3").unwrap().counted_by_key());
        assert!(!planned("FROM Order WHERE customer = 3 AND total_pence > 1").unwrap().counted_by_key());
        assert!(!planned("FROM Order WHERE customer > 3").unwrap().counted_by_key());
        assert!(planned("FROM Product WHERE stock < 5 AND NOT discontinued LIMIT 3").unwrap().batched());
        assert!(!planned("FROM Product WHERE stock < 5 LIMIT 3").unwrap().batched());
    }

    #[test]
    fn an_id_is_followed_with_on_but_never_chosen_without_it() {
        let mut models = models();
        let review = ModelInfo {
            name: "Review".into(),
            primary_key: vec!["id".into()],
            fields: vec![field("id"), FieldInfo { name: "product".into(), optional: false, kind: FieldKind::Id { target: "Product".into() } }],
            indexes: vec![index("product", &["product"])],
            sums: vec![],
            view: None,
        };
        models.push(review);
        let planned = |text: &str| plan(&parse(&lex(text).unwrap(), Dialect::Console).unwrap(), &models);
        assert_eq!(planned("FROM Review JOIN Product ON Review.product = Product.id").unwrap().joins[0].by, JoinBy::Get);
        assert_eq!(planned("FROM Product JOIN Review ON Product.id = Review.product").unwrap().joins[0].by, JoinBy::AllBy("product".into()));
        let e = planned("FROM Review JOIN Product").unwrap_err();
        assert!(e.message.contains("no reference links Product with Review"), "{e}");
    }

    #[test]
    fn joins_follow_a_top_level_reference_by_a_key() {
        let p = planned("FROM Order JOIN User ON Order.customer = User.id WHERE Order.customer = 3 AND User.admin ORDER BY Order.id DESC LIMIT 20").unwrap();
        assert_eq!(p.joins.len(), 1);
        assert_eq!(p.joins[0].by, JoinBy::Get);
        assert_eq!(explain(&p), "index customer = 3, reversed; join User by its primary key on Order.customer = User.id; filter User.admin; limit 20");
        let p = planned("FROM User JOIN Order ON User.id = Order.customer").unwrap();
        assert_eq!(p.joins[0].by, JoinBy::AllBy("customer".into()));
        let e = planned("FROM Order JOIN Product ON Order.lines = Product.id").unwrap_err();
        assert!(e.message.contains("tx.follow"), "{e}");
        let e = planned("FROM User JOIN Order ON User.id = Order.note").unwrap_err();
        assert!(e.message.contains("add `#[index]` to `note`"), "{e}");
        assert!(planned("FROM Order JOIN Nope ON Order.customer = Nope.id").unwrap_err().message.contains("no model called `Nope`"));
        assert!(planned("FROM Order JOIN User ON Order.customer = User.id WHERE Product.id = 1").unwrap_err().message.contains("isn't a model of this query"));
        assert!(planned("FROM Order JOIN User ON Delivery.packed_by = User.id").unwrap_err().message.contains("`Delivery` isn't in the query before User"));
        assert!(planned("FROM Order JOIN Order ON Order.id = Order.id").unwrap_err().message.contains("only once"));
    }

    #[test]
    fn a_join_without_on_follows_the_one_reference_that_links_its_model_either_way() {
        assert_eq!(explain(&planned("FROM Order JOIN User").unwrap()), "every row; join User by its primary key on Order.customer = User.id");
        assert_eq!(explain(&planned("FROM User JOIN Order").unwrap()), "every row; join Order by index customer on User.id = Order.customer");
        // Each join may link to any model before it, so every reference to those counts.
        assert_eq!(
            explain(&planned("FROM Delivery JOIN Order JOIN User ON Order.customer = User.id WHERE Delivery.id = 1").unwrap()),
            "primary key = 1; join Order by its primary key on Delivery.order = Order.id; join User by its primary key on Order.customer = User.id"
        );
        let e = planned("FROM Delivery JOIN Order JOIN User").unwrap_err();
        assert!(e.message.contains("3 references link User") && e.message.contains("`ON Order.customer = User.id`"), "{e}");
        // None, or two: say which, with `ON`.
        let e = planned("FROM Product JOIN User").unwrap_err();
        assert!(e.message.contains("no reference links User with Product"), "{e}");
        assert_eq!(e.at, Span::new(13, 22));
        for (text, two) in [("FROM Delivery JOIN User", "`ON Delivery.packed_by = User.id` or `ON Delivery.signed_by = User.id`"), ("FROM User JOIN Delivery", "`ON User.id = Delivery.packed_by` or `ON User.id = Delivery.signed_by`")] {
            let e = planned(text).unwrap_err();
            assert!(e.message.contains("2 references link") && e.message.contains(two), "{e}");
        }
        // With `ON`, either is fine.
        assert_eq!(planned("FROM User JOIN Delivery ON User.id = Delivery.signed_by").unwrap().joins[0].by, JoinBy::AllBy("signed_by".into()));
        // A field's name never links models: Order has no reference to Product.
        assert!(planned("FROM Order JOIN Product").unwrap_err().message.contains("no reference links"));
    }

    #[test]
    fn unknown_models_and_fields_are_refused_where_they_are() {
        let e = planned("FROM Product WHERE pri < 5").unwrap_err();
        assert_eq!((e.message.as_str(), e.at), ("Product has no field `pri`", Span::new(19, 22)));
        assert!(planned("FROM Nope").unwrap_err().message.contains("no model called `Nope`"));
        assert!(planned("SELECT nope FROM Product").unwrap_err().message.contains("no field `nope`"));
        assert!(planned("FROM Product ORDER BY nope").unwrap_err().message.contains("no field `nope`"));
    }

    fn refused(text: &str, why: &str) -> QueryError {
        let e = planned(text).expect_err("refused");
        assert!(e.message.contains(why), "{e:?}");
        e
    }

    #[test]
    fn a_grouped_query_reads_an_index_s_kept_counts_and_sums() {
        let p = planned("SELECT customer, COUNT(*), SUM(total_pence) FROM Order GROUP BY customer").unwrap();
        assert_eq!(p.aggregate, Some(Aggregate::Groups { index: "customer".into(), items: vec![GroupItem::Part(0), GroupItem::Count, GroupItem::Sum("total_pence_by_customer".into())] }));
        assert_eq!(explain(&p), "groups of index customer (all), counted, with sum total_pence_by_customer");
        assert!(p.warning.is_none() && p.filter.is_none());
        // Its items in any order; only sums, and no count.
        assert_eq!(explained("SELECT SUM(total_pence), placed_on FROM Order GROUP BY placed_on"), "groups of index placed_on (all), with sum total_pence_by_placed_on");
        // Two fields: the index on both, in that order; the `WHERE` narrows it.
        let p = planned("SELECT placed_on, customer, COUNT(*) FROM Order WHERE customer = 3 AND placed_on >= 10 GROUP BY customer, placed_on").unwrap();
        assert_eq!(p.aggregate, Some(Aggregate::Groups { index: "customer_placed_on".into(), items: vec![GroupItem::Part(1), GroupItem::Part(0), GroupItem::Count] }));
        assert_eq!(explain(&p), "groups of index customer_placed_on = 3, >= 10, counted");
        assert_eq!(explained("SELECT stock, COUNT(*) FROM Product WHERE stock IN (1, 2) GROUP BY stock LIMIT 5"), "groups of look up index stock IN (1, 2), counted; limit 5");
        // An optional index has no `None` group, with or without `IS NOT NULL`; `<` narrows it.
        assert_eq!(explained("SELECT added_at, COUNT(*) FROM Product WHERE added_at < 9 GROUP BY added_at"), "groups of index added_at < 9, counted");
        assert_eq!(explained("SELECT added_at FROM Product WHERE added_at IS NOT NULL GROUP BY added_at"), "groups of index added_at (all)");
        // An index made by a function, by `USE INDEX`.
        assert_eq!(explained("SELECT on_sale, COUNT(*) FROM Product USE INDEX (on_sale) GROUP BY on_sale"), "groups of index on_sale (all), counted");
    }

    #[test]
    fn groups_in_key_order_stream_and_sorted_ones_warn_only_with_a_limit() {
        assert_eq!(explained("SELECT customer, COUNT(*) FROM Order GROUP BY customer ORDER BY customer LIMIT 3"), "groups of index customer (all), counted; limit 3");
        assert_eq!(explained("SELECT customer, placed_on FROM Order GROUP BY customer, placed_on ORDER BY customer"), "groups of index customer_placed_on (all)");
        let p = planned("SELECT customer, SUM(total_pence) FROM Order GROUP BY customer ORDER BY SUM(total_pence) DESC LIMIT 10").unwrap();
        assert_eq!(explain(&p), "groups of index customer (all), with sum total_pence_by_customer; sort by SUM(total_pence) DESC; limit 10");
        let w = p.warning.unwrap();
        assert_eq!(w.message, "this reads every group of index `customer` to sort them, then keeps 10. Allow it with `#[allow(deprecated)]`");
        assert_eq!(w.at, Span::new(94, 99));
        let w = planned("SELECT placed_on FROM Order WHERE placed_on > 5 GROUP BY placed_on ORDER BY placed_on DESC LIMIT 2").unwrap().warning.unwrap();
        assert!(w.message.contains("in the `WHERE`'s range"), "{w:?}");
        // Without a `LIMIT` it reads what it says.
        let p = planned("SELECT customer, COUNT(*) FROM Order GROUP BY customer ORDER BY COUNT(*) DESC").unwrap();
        assert_eq!(explain(&p), "groups of index customer (all), counted; sort by COUNT(*) DESC");
        assert!(p.warning.is_none());
    }

    #[test]
    fn a_grouped_query_that_would_need_rows_is_refused() {
        refused("SELECT name, COUNT(*) FROM Product GROUP BY name", "`GROUP BY name` needs an index on `name`, whose kept counts are the groups: add `#[index]` to it");
        refused("SELECT placed_on, customer FROM Order GROUP BY placed_on, customer", "needs an index on (`placed_on`, `customer`) in that order");
        refused("SELECT id FROM Order GROUP BY id", "primary key, so each group would be one row");
        let e = refused("SELECT customer FROM Order WHERE customer = 1 AND total_pence > 5 GROUP BY customer", "can only narrow its groups, with terms on index `customer`'s key: `total_pence > 5` would need the rows");
        assert_eq!(e.at, Span::new(50, 61));
        refused("SELECT customer FROM Order WHERE customer = 1 OR customer = 2 GROUP BY customer", "would need the rows");
        refused("SELECT customer, placed_on FROM Order WHERE placed_on = 1 GROUP BY customer, placed_on", "`placed_on = 1` would need the rows");
        refused("SELECT stock, SUM(stock) FROM Product GROUP BY stock", "`SUM(stock)` for each group of index `stock` needs a sum of `stock` kept by it: add `#[sum(by = stock)]` to `stock`");
        refused("SELECT customer FROM Order GROUP BY customer ORDER BY SUM(note)", "add `#[sum(by = customer)]` to `note`");
        refused("SELECT stock FROM Product USE INDEX (on_sale) GROUP BY stock", "`GROUP BY on_sale`");
        refused("SELECT COUNT(*) FROM Missing GROUP BY x", "no model called `Missing`");
        refused("SELECT colour, COUNT(*) FROM Product GROUP BY colour", "no field `colour`");
    }

    #[test]
    fn one_value_reads_a_kept_count_sum_or_key() {
        // `COUNT(*)`: found as rows are, and counted.
        let p = planned("SELECT COUNT(*) FROM Order WHERE customer = 3").unwrap();
        assert_eq!(p.aggregate, Some(Aggregate::Count));
        assert!(p.counted_by_key());
        assert_eq!(explain(&p), "index customer = 3");
        assert!(planned("SELECT COUNT(*) FROM Order WHERE note = 1").unwrap().warning.is_some());
        // `SUM`: the total, a group's, or a range of groups'.
        assert_eq!(explained("SELECT SUM(total_pence) FROM Order"), "sum total_pence");
        assert_eq!(explained("SELECT SUM(total_pence) FROM Order WHERE customer = 3"), "sum total_pence_by_customer, over index customer = 3");
        assert_eq!(explained("SELECT SUM(total_pence) FROM Order WHERE placed_on BETWEEN 1 AND 7"), "sum total_pence_by_placed_on, over index placed_on BETWEEN 1 AND 7");
        assert_eq!(explained("SELECT SUM(total_pence) FROM Order WHERE customer = 3 AND placed_on > 7"), "sum spent, over index customer_placed_on = 3, > 7");
        assert_eq!(explained("SELECT SUM(total_pence) FROM Order USE INDEX (placed_on)"), "sum total_pence_by_placed_on, over index placed_on (all)");
        // `MIN` and `MAX`: an end of an index on the field, or of the primary key.
        let p = planned("SELECT MIN(stock) FROM Product").unwrap();
        assert_eq!(p.aggregate, Some(Aggregate::End { max: false }));
        assert_eq!(explain(&p), "first key of index stock (all)");
        assert_eq!(explained("SELECT MAX(stock) FROM Product WHERE stock < 10"), "last key of index stock < 10");
        assert_eq!(explained("SELECT MAX(id) FROM Product"), "last key of primary key (all)");
        assert_eq!(explained("SELECT MAX(added_at) FROM Product"), "last key of index added_at (all)");
        assert!(planned("SELECT MAX(id) FROM Product").unwrap().warning.is_none());
    }

    #[test]
    fn one_value_that_would_need_rows_is_refused() {
        refused("SELECT SUM(price_pence) FROM Product", "`SUM(price_pence)` adds up a kept sum of `price_pence`, and Product has none: add `#[sum]` to `price_pence`");
        let e = refused("SELECT SUM(stock) FROM Product WHERE discontinued", "add `#[sum(by = discontinued)]` to `stock` (with an index on `discontinued`)");
        assert_eq!(e.at, Span::new(37, 49));
        refused("SELECT SUM(total_pence) FROM Order WHERE customer = 3 AND note = 1", "add `#[sum(by = note)]`");
        refused("SELECT MIN(price_pence) FROM Product", "`MIN(price_pence)` reads the first or last key of an index on `price_pence`, and Product has none: add `#[index]` to `price_pence`");
        refused("SELECT MAX(stock) FROM Product WHERE discontinued", "`MAX(stock)`'s `WHERE` can only narrow `stock`: `discontinued` would need the rows");
        refused("SELECT MIN(stock) FROM Product USE INDEX (code)", "add `#[index]` to `stock`");
    }
}
