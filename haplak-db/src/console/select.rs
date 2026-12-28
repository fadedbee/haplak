//! The console's queries: `select` reads, from a snapshot's JSON rows, what `query!` reads from
//! a transaction's Rust ones (the same plan, the same ranges, the same order), `explain` shows
//! the plan, and `rust` prints the `Tx` calls that do the query.

use super::{Console, ShownRows};
use crate::pure::console::{json_key, literal_key, passes, rows_text, shown, table, value_text, withheld};
use crate::pure::envelope::{EntryRange, KeyRange};
use crate::pure::fields::{FieldDef, IndexInfo, Shape};
use crate::pure::key::{decode_key, Key};
use crate::pure::query_rust::{rust, RustModel};
use crate::pure::store::{Row, Snapshot};
use crate::model::ModelCodec;
use crate::query::{index_keys, key_range_of_keys};
use haplak_db_query::{self as q, Access, Count, Dialect, Expr, FieldRef, JoinBy, KeyRef, OrderPlan, Plan, Projection, QueryError, Value as QValue};
use serde_json::Value as J;
use std::cmp::Ordering;
use std::ops::Bound;

/// How many rows a filtered read takes at a time, as `query!` does.
const PAGE: usize = 256;

/// A model the console may query: how the planner sees it, and its codec.
pub(crate) struct Described<'a> {
    pub codec: &'a ModelCodec,
    pub info: q::ModelInfo,
}

/// One model's row in an answer: its primary key, and its fields as serde writes them.
#[derive(Clone, Debug)]
struct Got {
    pk: Key,
    row: Row,
    json: J,
}

/// Where a plan reads: what one `Tx` call reads (as `crate::query::Source`, but for the
/// console's indexes, whose names aren't `'static`).
#[derive(Clone, Debug)]
enum Src {
    Get(Key),
    Keys(KeyRange),
    Index(String, EntryRange),
}

/// A planned query, with the models it reads, in the order it names them.
struct Planned<'d, 'a> {
    query: q::Query,
    plan: Plan,
    models: Vec<&'d Described<'a>>,
}

/// A query error, as the query with the place underlined.
pub fn underlined(text: &str, e: &QueryError) -> String {
    let start = text.get(..e.at.start.min(text.len())).map_or(0, |s| s.chars().count());
    let width = text.get(e.at.start.min(text.len())..e.at.end.min(text.len())).map_or(1, |s| s.chars().count()).max(1);
    format!("{text}\n{}{} {}", " ".repeat(start), "^".repeat(width), e.message)
}

/// The shape of part `part` of a key of shape `key` with `parts` parts.
fn part_shape(key: &Shape, parts: usize, part: usize) -> Shape {
    match key {
        Shape::Tuple(shapes) if parts > 1 => shapes.get(part).cloned().unwrap_or(Shape::Json),
        other => other.clone(),
    }
}

impl<'a, S: Snapshot> Console<'a, S> {
    /// Every model the console may query, described as `query!`'s hidden macro describes it:
    /// fields by their Rust names, references by the index each has, and only the indexes that
    /// may be read (none over a field that isn't shown, or still being built).
    pub(crate) fn described(&self) -> Vec<Described<'a>> {
        let mut out = Vec::new();
        for (codec, view) in self.models.codecs().map(|c| (c, None)).chain(self.views().map(|v| (&v.codec, Some(v)))).filter(|(c, _)| self.recorded.models.contains_key(&c.id)) {
            let recorded = &self.recorded.models[&codec.id];
            let fields = codec
                .fields
                .fields
                .iter()
                .map(|f| {
                    let reference = recorded.indexes.get(&f.name).and_then(|i| i.references);
                    let target = reference.and_then(|r| self.recorded.models.get(&r.model)).map(|m| m.name.clone());
                    let mut deeper = Vec::new();
                    f.shape.references(&mut deeper);
                    let top = matches!(&f.shape, Shape::Id { .. }) || matches!(&f.shape, Shape::Option(s) if matches!(**s, Shape::Id { .. }));
                    let kind = match (target, &f.shape) {
                        (Some(target), _) => q::FieldKind::Reference { target },
                        (None, _) if !deeper.is_empty() && !top => q::FieldKind::HoldsReferences,
                        // An unchecked `Id`: no index of references, but its shape names its model.
                        (None, Shape::Id { model, .. }) => q::FieldKind::Id { target: model.clone() },
                        (None, Shape::Option(inner)) if matches!(&**inner, Shape::Id { .. }) => match &**inner {
                            Shape::Id { model, .. } => q::FieldKind::Id { target: model.clone() },
                            _ => q::FieldKind::Plain,
                        },
                        (None, _) => q::FieldKind::Plain,
                    };
                    q::FieldInfo { name: f.query_name().to_string(), optional: matches!(f.shape, Shape::Option(_)), kind }
                })
                .collect();
            let rust = |serde: &String| codec.fields.fields.iter().find(|f| f.name == *serde).map_or_else(|| serde.clone(), |f| f.query_name().to_string());
            let indexes = codec
                .indexes
                .iter()
                .filter(|i| super::may_look_up(&codec.fields, i, self.show_hidden) && recorded.indexes.get(&i.name).is_some_and(|d| !d.building))
                .map(|i| {
                    let (on, optional) = match &i.by {
                        // Its keys may leave rows out: read only where none is wanted.
                        Some(_) => (q::IndexOn::Function, true),
                        None => {
                            let optional = i.fields.iter().enumerate().any(|(n, f)| {
                                let field = codec.fields.fields.iter().find(|d| d.name == *f);
                                field.is_some_and(|d| matches!(d.shape, Shape::Option(_))) && !matches!(part_shape(&i.key, i.fields.len(), n), Shape::Option(_))
                            });
                            (q::IndexOn::Fields(i.fields.iter().map(rust).collect()), optional)
                        }
                    };
                    q::IndexInfo { name: i.name.clone(), on, unique: i.unique, optional }
                })
                .collect();
            let primary_key = codec.fields.primaries().iter().map(|f| f.query_name().to_string()).collect();
            // Its sums, each with the field it adds up: none for a function's, or a field that
            // isn't shown (its total would show what it holds).
            let sums = recorded
                .sums
                .iter()
                .filter(|(_, s)| !s.building)
                .map(|(name, s)| {
                    let field = match &s.over {
                        Some(o) if o.starts_with("by(") => None,
                        Some(o) => codec.fields.fields.iter().find(|f| f.name == *o),
                        None => {
                            let after = s.by.as_ref().and_then(|by| name.strip_suffix(&format!("_by_{by}"))).unwrap_or(name);
                            codec.fields.fields.iter().find(|f| f.query_name() == after)
                        }
                    };
                    let field = field.filter(|f| withheld(f, self.show_hidden).is_none()).map(|f| f.query_name().to_string());
                    q::SumInfo { name: name.clone(), field, by: s.by.clone() }
                })
                .collect();
            let view = view.map(|v| q::ViewInfo { of: v.of.to_string(), own: v.own.iter().map(|(name, _)| name.clone()).collect() });
            out.push(Described { codec, info: q::ModelInfo { name: codec.name.to_string(), primary_key, fields, indexes, sums, view } });
        }
        out
    }

    /// `query` lexed, parsed, planned, and checked to name no field that isn't shown.
    fn planned<'d>(&self, text: &str, described: &'d [Described<'a>]) -> Result<Planned<'d, 'a>, QueryError> {
        let query = q::parse(&q::lex(text)?, Dialect::Console)?;
        let by_name = |name: &str| described.iter().find(|d| d.info.name == name);
        // Naming a field that isn't shown would show it: by the rows a test of it keeps, or by
        // its groups, total or ends. Checked before planning, which would only find no index
        // or sum for it (those over a field that isn't shown aren't described).
        let mut models: Vec<&'d Described<'a>> = Vec::new();
        for path in std::iter::once(&query.from).chain(query.joins.iter().map(|j| &j.model)) {
            if let Some(d) = by_name(path.name()) {
                models.push(d);
            }
        }
        let mut named: Vec<&FieldRef> = Vec::new();
        match &query.projection {
            Projection::Fields(fs) => named.extend(fs),
            Projection::Aggregates(items) => named.extend(items.iter().map(|i| &i.field)),
            Projection::All => {}
        }
        if let Some((_, e)) = &query.filter {
            named.extend(e.fields());
        }
        if let Some((_, g)) = &query.group {
            named.extend(g);
        }
        named.extend(query.order.iter().map(|o| &o.field));
        named.extend(query.joins.iter().filter_map(|j| j.on.as_ref()).flat_map(|(l, r)| [l, r]));
        for f in named {
            if let Some((d, def)) = self.def_in(&models, f)
                && withheld(def, self.show_hidden).is_some()
            {
                return Err(QueryError::new(format!("{}'s {} isn't shown, so a query can't name it", d.codec.name, f.name.text), f.at()));
            }
        }
        let infos: Vec<q::ModelInfo> = described.iter().map(|d| d.info.clone()).collect();
        let plan = q::plan(&query, &infos)?;
        let mut models = Vec::new();
        for name in std::iter::once(&plan.model).chain(plan.joins.iter().map(|j| &j.model)) {
            models.push(by_name(name).ok_or_else(|| QueryError::new(format!("there's no model called `{name}`"), query.from.at()))?);
        }
        let planned = Planned { query, plan, models };
        // A join without `ON` names its fields only in its plan.
        for f in planned.plan.joins.iter().flat_map(|j| [&j.from, &j.to]) {
            if let Some((d, def)) = self.def(&planned, f)
                && withheld(def, self.show_hidden).is_some()
            {
                return Err(QueryError::new(format!("{}'s {} isn't shown, so a query can't name it", d.codec.name, f.name.text), f.at()));
            }
        }
        Ok(planned)
    }

    /// Field `f`'s model (of `models`, the `FROM` model first) and definition.
    fn def_in<'p>(&self, models: &[&'p Described<'a>], f: &FieldRef) -> Option<(&'p Described<'a>, &'a FieldDef)> {
        let d = match &f.model {
            None => *models.first()?,
            Some(m) => *models.iter().find(|d| d.info.name == m.text)?,
        };
        Some((d, d.codec.fields.fields.iter().find(|x| x.query_name() == f.name.text)?))
    }

    /// Which of the query's models field `f` is of (by position), as `query!` takes it: the
    /// model it names, or the `FROM` model.
    fn model_of(planned: &Planned<'_, 'a>, f: &FieldRef) -> Option<usize> {
        match &f.model {
            None => Some(0),
            Some(m) => planned.models.iter().position(|d| d.info.name == m.text),
        }
    }

    fn def<'p>(&self, planned: &'p Planned<'_, 'a>, f: &FieldRef) -> Option<(&'p Described<'a>, &'a FieldDef)> {
        let d = planned.models[Self::model_of(planned, f)?];
        Some((d, d.codec.fields.fields.iter().find(|x| x.query_name() == f.name.text)?))
    }

    /// `shape`, with every reference's key filled in, however deep.
    fn deep(&self, shape: &Shape) -> Shape {
        match shape {
            Shape::Option(s) => Shape::Option(Box::new(self.deep(s))),
            Shape::Seq(s) => Shape::Seq(Box::new(self.deep(s))),
            Shape::Map(k, v) => Shape::Map(Box::new(self.deep(k)), Box::new(self.deep(v))),
            Shape::Tuple(parts) => Shape::Tuple(parts.iter().map(|p| self.deep(p)).collect()),
            other => self.resolved(other, 0),
        }
    }

    /// Field `f` of a joined row: its shape and value.
    fn field(&self, planned: &Planned<'_, 'a>, row: &[Got], f: &FieldRef) -> Result<(Shape, J), String> {
        let m = Self::model_of(planned, f).ok_or_else(|| format!("`{}` isn't a model of this query", f.text()))?;
        let def = planned.models[m].codec.fields.fields.iter().find(|x| x.query_name() == f.name.text);
        let def = def.ok_or_else(|| format!("{} has no field `{}`", planned.models[m].codec.name, f.name.text))?;
        let value = row.get(m).and_then(|g| g.json.get(&def.name)).cloned().unwrap_or(J::Null);
        Ok((self.deep(&def.shape), value))
    }

    /// The shape of part `part` of key `key` of the `FROM` model.
    fn key_shape(&self, d: &Described<'a>, key: &KeyRef, part: usize) -> Shape {
        match key {
            KeyRef::PrimaryKey => part_shape(&self.primary(d.codec), Self::parts(d, key), part),
            KeyRef::Index(name) => {
                let Some(i) = d.codec.indexes.iter().find(|i| i.name == *name) else { return Shape::Json };
                let parts = if i.by.is_some() { 1 } else { i.fields.len() };
                part_shape(&self.resolved(&i.key, 0), parts, part)
            }
        }
    }

    fn parts(d: &Described<'a>, key: &KeyRef) -> usize {
        match key {
            KeyRef::PrimaryKey => d.info.primary_key.len(),
            KeyRef::Index(name) => d.codec.indexes.iter().find(|i| i.name == *name).map_or(1, |i: &IndexInfo| if i.by.is_some() { 1 } else { i.fields.len() }),
        }
    }

    fn value_key(&self, d: &Described<'a>, key: &KeyRef, part: usize, v: &QValue) -> Result<Vec<u8>, QueryError> {
        match v {
            QValue::Literal(lit, at) => literal_key(&self.key_shape(d, key, part), lit).map_err(|e| QueryError::new(e, *at)),
            QValue::Hole { text, at, .. } => Err(QueryError::new(format!("{{{text}}}: values here are literals"), *at)),
        }
    }

    /// The bounds of the next part of a key, as keys, as `query!` makes them.
    fn bounds(&self, d: &Described<'a>, key: &KeyRef, part: usize, range: &q::KeyRange) -> Result<(Bound<Key>, Bound<Key>), QueryError> {
        if let Some(prefix) = &range.prefix {
            let shape = self.key_shape(d, key, part);
            let at = d.info.name.len();
            let k = |s: &str| literal_key(&shape, &q::Literal::Str(s.to_string())).map(Key).map_err(|e| QueryError::new(e, q::Span::new(at, at)));
            let to = match q::prefix_end(prefix) {
                Some(end) => Bound::Excluded(k(&end)?),
                None => Bound::Unbounded,
            };
            return Ok((Bound::Included(k(prefix)?), to));
        }
        let bound = |b: &Option<(QValue, bool)>| -> Result<Bound<Key>, QueryError> {
            Ok(match b {
                Some((v, true)) => Bound::Included(Key(self.value_key(d, key, part, v)?)),
                Some((v, false)) => Bound::Excluded(Key(self.value_key(d, key, part, v)?)),
                None => Bound::Unbounded,
            })
        };
        Ok((bound(&range.from)?, bound(&range.to)?))
    }

    fn prefix(&self, d: &Described<'a>, key: &KeyRef, eq: &[QValue]) -> Result<Vec<u8>, QueryError> {
        let mut out = Vec::new();
        for (i, v) in eq.iter().enumerate() {
            out.extend(self.value_key(d, key, i, v)?);
        }
        Ok(out)
    }

    /// Where the plan reads, as `query!`'s expansion reads.
    fn sources(&self, d: &Described<'a>, access: &Access) -> Result<Vec<Src>, QueryError> {
        Ok(match access {
            Access::Full | Access::InOrder { key: KeyRef::PrimaryKey, .. } => vec![Src::Keys(KeyRange::all())],
            Access::InOrder { key: KeyRef::Index(name), .. } => vec![Src::Index(name.clone(), index_keys(Vec::new(), None, false, false).into())],
            Access::Range { key: KeyRef::PrimaryKey, range } if Self::parts(d, &KeyRef::PrimaryKey) == 1 => match range.eq.first() {
                Some(v) => vec![Src::Get(Key(self.value_key(d, &KeyRef::PrimaryKey, 0, v)?))],
                None => vec![Src::Keys(key_range_of_keys(self.bounds(d, &KeyRef::PrimaryKey, 0, range)?))],
            },
            Access::Range { key, range } => {
                let n = Self::parts(d, key);
                let prefix = self.prefix(d, key, &range.eq)?;
                let next = if range.from.is_some() || range.to.is_some() || range.prefix.is_some() { Some(self.bounds(d, key, range.eq.len(), range)?) } else { None };
                let whole = range.eq.len() == n;
                vec![match key {
                    KeyRef::PrimaryKey if whole => Src::Get(Key(prefix)),
                    KeyRef::PrimaryKey => Src::Keys(index_keys(prefix, next, whole, range.eq.len() + 1 == n)),
                    KeyRef::Index(name) => Src::Index(name.clone(), index_keys(prefix, next, whole, range.eq.len() + 1 == n).into()),
                }]
            }
            Access::Lookups { key, eq, values } => {
                let part = eq.len();
                let prefix = self.prefix(d, key, eq)?;
                let whole = part + 1 == Self::parts(d, key);
                let mut each = Vec::new();
                for v in values {
                    let k = self.value_key(d, key, part, v)?;
                    let mut p = prefix.clone();
                    p.extend(&k);
                    let src = match key {
                        KeyRef::PrimaryKey if whole => Src::Get(Key(p.clone())),
                        KeyRef::PrimaryKey => Src::Keys(index_keys(p.clone(), None, whole, false)),
                        KeyRef::Index(name) => Src::Index(name.clone(), index_keys(p.clone(), None, whole, false).into()),
                    };
                    each.push((p, src));
                }
                // One look-up for each distinct key, in the keys' order.
                each.sort_by(|a, b| a.0.cmp(&b.0));
                each.dedup_by(|a, b| a.0 == b.0);
                each.into_iter().map(|(_, s)| s).collect()
            }
        })
    }

    /// Up to `want` rows of a source, from the end `desc` says: each with its entry's key (the
    /// primary key, but for an index).
    fn page(&self, codec: &ModelCodec, src: &Src, desc: bool, want: usize) -> Result<Vec<(Key, Got)>, String> {
        let got = |key: Key, pk: Key, row: Row| -> Result<(Key, Got), String> {
            let json = self.json(codec, &pk, &row)?;
            Ok((key, Got { pk, row, json }))
        };
        match src {
            Src::Get(k) => self.snapshot.get(codec.id, k).into_iter().take(want).map(|r| got(k.clone(), k.clone(), r)).collect(),
            Src::Keys(range) => {
                let rows = if desc { self.snapshot.scan_last(codec.id, range, want) } else { self.snapshot.scan_first(codec.id, range, want) };
                rows.into_iter().map(|(k, r)| got(k.clone(), k, r)).collect()
            }
            Src::Index(name, entries) => {
                let found = if desc { self.snapshot.index_scan_last(codec.id, name, entries, want) } else { self.snapshot.index_scan_first(codec.id, name, entries, want) };
                found.into_iter().filter_map(|(k, pk)| self.snapshot.get(codec.id, &pk).map(|r| got(k, pk, r))).collect()
            }
        }
    }

    /// What is left of a source after the entry `(key, pk)`.
    fn rest(src: &Src, key: &Key, pk: &Key, desc: bool) -> Option<Src> {
        match src {
            Src::Get(_) => None,
            Src::Keys(r) => Some(Src::Keys(if desc { r.before_key(pk) } else { r.after_key(pk) })),
            Src::Index(name, e) => Some(Src::Index(name.clone(), if desc { e.before_entry(key, pk) } else { e.after_entry(key, pk) })),
        }
    }

    /// The rows of the model joined by `j` that row `row` finds.
    fn joined(&self, planned: &Planned<'_, 'a>, row: &[Got], j: usize) -> Result<Vec<Got>, String> {
        let join = &planned.plan.joins[j];
        let target = planned.models[j + 1].codec;
        let (shape, value) = self.field(planned, row, &join.from)?;
        let (shape, value) = match (shape, value) {
            (Shape::Option(_), J::Null) => return Ok(Vec::new()),
            (Shape::Option(inner), v) => (*inner, v),
            other => other,
        };
        let key = json_key(&shape, &value).map(Key).ok_or_else(|| format!("{} can't be joined on: it is a {}", join.from.text(), crate::pure::console::shape_text(&shape)))?;
        let pks = match &join.by {
            JoinBy::Get => vec![key],
            JoinBy::AllBy(index) => self.snapshot.index_scan_first(target.id, index, &KeyRange::only(&key).into(), usize::MAX).into_iter().map(|(_, pk)| pk).collect(),
        };
        let mut out = Vec::new();
        for pk in pks {
            if let Some(r) = self.snapshot.get(target.id, &pk) {
                let json = self.models.row_json(target.id, r.model_version, &r.value).map_err(|e| e.to_string())?;
                out.push(Got { pk, row: r, json });
            }
        }
        Ok(out)
    }

    /// Row `m`, read: the joined rows it gives that pass the filter, added to `out`.
    fn take(&self, planned: &Planned<'_, 'a>, own: &[&Expr], others: &[&Expr], m: Got, out: &mut Vec<Vec<Got>>) -> Result<(), String> {
        let test = |terms: &[&Expr], row: &[Got]| -> Result<bool, String> {
            for t in terms {
                if !passes(t, &|f| self.field(planned, row, f))? {
                    return Ok(false);
                }
            }
            Ok(true)
        };
        let base = [m];
        if !test(own, &base)? {
            return Ok(());
        }
        let mut rows = vec![base.to_vec()];
        for j in 0..planned.plan.joins.len() {
            let mut next = Vec::new();
            for row in rows {
                for g in self.joined(planned, &row, j)? {
                    let mut longer = row.clone();
                    longer.push(g);
                    next.push(longer);
                }
            }
            rows = next;
        }
        for row in rows {
            if test(others, &row)? {
                out.push(row);
            }
        }
        Ok(())
    }

    /// The rows a planned query gives, at most `limit` of them, as `Tx::select` gives them.
    fn rows(&self, planned: &Planned<'_, 'a>, limit: Option<usize>) -> Result<Vec<Vec<Got>>, String> {
        let mut out = Vec::new();
        if limit == Some(0) {
            return Ok(out);
        }
        let plan = &planned.plan;
        let from = planned.models[0];
        let sources = self.sources(from, &plan.access).map_err(|e| e.message)?;
        let sorted = match &plan.order {
            OrderPlan::Sorted(items) => Some(items),
            _ => None,
        };
        let desc = plan.order == OrderPlan::Reversed;
        let sources: Vec<Src> = if desc { sources.into_iter().rev().collect() } else { sources };
        let (own, others): (Vec<&Expr>, Vec<&Expr>) = match &plan.filter {
            Some(e) => e.and_terms().into_iter().partition(|t| t.fields().iter().all(|f| Self::model_of(planned, f) == Some(0))),
            None => (Vec::new(), Vec::new()),
        };
        match (limit, sorted) {
            // Streamed: read no more than it needs.
            (Some(n), None) => {
                for mut src in sources {
                    loop {
                        let page = self.page(from.codec, &src, desc, PAGE)?;
                        let next = if page.len() == PAGE { page.last().and_then(|(k, g)| Self::rest(&src, k, &g.pk, desc)) } else { None };
                        for (_, g) in page {
                            self.take(planned, &own, &others, g, &mut out)?;
                            if out.len() >= n {
                                out.truncate(n);
                                return Ok(out);
                            }
                        }
                        match next {
                            Some(rest) => src = rest,
                            None => break,
                        }
                    }
                }
            }
            _ => {
                for src in sources {
                    for (_, g) in self.page(from.codec, &src, desc, usize::MAX)? {
                        self.take(planned, &own, &others, g, &mut out)?;
                    }
                }
                if let Some(items) = sorted {
                    // By each item's key, then by the rows' primary keys, as `query!` sorts.
                    let mut keyed = Vec::with_capacity(out.len());
                    for row in out {
                        let mut keys = Vec::new();
                        for item in items {
                            let (shape, value) = self.field(planned, &row, &item.field)?;
                            keys.push(json_key(&shape, &value).ok_or_else(|| format!("{} can't be sorted by: it is a {}", item.field.text(), crate::pure::console::shape_text(&shape)))?);
                        }
                        keyed.push((keys, row));
                    }
                    keyed.sort_by(|(a, ra), (b, rb)| {
                        let by_items = items.iter().zip(a.iter().zip(b)).fold(Ordering::Equal, |o, (item, (x, y))| o.then_with(|| if item.desc { y.cmp(x) } else { x.cmp(y) }));
                        by_items.then_with(|| ra.iter().map(|g| &g.pk).cmp(rb.iter().map(|g| &g.pk)))
                    });
                    out = keyed.into_iter().map(|(_, r)| r).collect();
                }
                if let Some(n) = limit {
                    out.truncate(n);
                }
            }
        }
        Ok(out)
    }

    /// The ranges of an index's keys a plan reads, in key order, as a grouped or one-value
    /// query reads them.
    fn key_ranges(&self, d: &Described<'a>, access: &Access) -> Result<Vec<KeyRange>, QueryError> {
        Ok(match access {
            Access::Range { key: key @ KeyRef::Index(_), range } => {
                let n = Self::parts(d, key);
                let prefix = self.prefix(d, key, &range.eq)?;
                let next = if range.from.is_some() || range.to.is_some() || range.prefix.is_some() { Some(self.bounds(d, key, range.eq.len(), range)?) } else { None };
                vec![index_keys(prefix, next, range.eq.len() == n, range.eq.len() + 1 == n)]
            }
            Access::Lookups { key: key @ KeyRef::Index(_), eq, values } => {
                let part = eq.len();
                let prefix = self.prefix(d, key, eq)?;
                let whole = part + 1 == Self::parts(d, key);
                let mut each = Vec::new();
                for v in values {
                    let mut p = prefix.clone();
                    p.extend(self.value_key(d, key, part, v)?);
                    each.push(index_keys(p, None, whole, false));
                }
                each.sort_by(|a, b| a.from.cmp(&b.from));
                each.dedup();
                each
            }
            _ => vec![KeyRange::all()],
        })
    }

    /// The shape of index `index`'s whole key.
    fn index_shape(&self, d: &Described<'a>, index: &str) -> Shape {
        d.codec.indexes.iter().find(|i| i.name == index).map_or(Shape::Json, |i| self.resolved(&i.key, 0))
    }

    /// A grouped query's groups, as `GroupQuery` reads them: each key's bytes, its count, and
    /// its totals in `sums`; sorted and limited as its plan says.
    fn groups(&self, planned: &Planned<'_, 'a>, index: &str, items: &[q::GroupItem]) -> Result<Vec<Group>, String> {
        let (plan, d) = (&planned.plan, planned.models[0]);
        let id = d.codec.id;
        let sums = Self::group_sums(planned, index, items);
        let ranges = self.key_ranges(d, &plan.access).map_err(|e| e.message)?;
        let sorted = matches!(plan.order, OrderPlan::Sorted(_));
        let want = if sorted { usize::MAX } else { Self::limit(planned).unwrap_or(usize::MAX) };
        let mut out = Vec::new();
        for range in &ranges {
            if out.len() >= want {
                break;
            }
            let counts = self.snapshot.index_groups(id, index, range, want - out.len());
            let Some((last, _)) = counts.last() else { continue };
            let counted = if want == usize::MAX { range.clone() } else { range.through_key(last) };
            let totals: Vec<std::collections::BTreeMap<Key, crate::Amount>> = sums.iter().map(|s| self.snapshot.sum_groups(id, s, &counted, usize::MAX).into_iter().collect()).collect();
            for (key, n) in counts {
                let amounts = totals.iter().map(|t| t.get(&key).copied().unwrap_or(crate::Amount::ZERO)).collect();
                out.push(Group { key, count: n, totals: amounts });
            }
        }
        if let OrderPlan::Sorted(order) = &plan.order {
            let shape = self.index_shape(d, index);
            let n_parts = Self::parts(d, &KeyRef::Index(index.to_string()));
            let names: Vec<String> = planned.query.group.as_ref().map(|(_, g)| g.iter().map(|f| f.name.text.clone()).collect()).unwrap_or_default();
            // Each group's sort keys: a part of its key as its own bytes, its count, a total.
            let mut keyed: Vec<(Vec<Ordered>, Group)> = Vec::new();
            for g in out {
                let json = decode_key(&g.key, &shape)?;
                let mut keys = Vec::new();
                for o in order {
                    keys.push(match o.agg {
                        Some(q::Agg::Count) => Ordered::Count(g.count),
                        Some(_) => {
                            let s = Self::sum_of(planned, index, &o.field).unwrap_or_default();
                            Ordered::Total(sums.iter().position(|x| *x == s).map_or(crate::Amount::ZERO, |j| g.totals[j]))
                        }
                        None => {
                            let i = names.iter().position(|x| *x == o.field.name.text).unwrap_or(0);
                            let (part_shape, part) = Self::part(&shape, &json, n_parts, i);
                            Ordered::Key(json_key(&part_shape, &part).unwrap_or_default())
                        }
                    });
                }
                keyed.push((keys, g));
            }
            keyed.sort_by(|(a, ga), (b, gb)| {
                let mut c = std::cmp::Ordering::Equal;
                for ((x, y), o) in a.iter().zip(b).zip(order) {
                    c = c.then_with(|| if o.desc { y.cmp(x) } else { x.cmp(y) });
                }
                c.then_with(|| ga.key.cmp(&gb.key))
            });
            out = keyed.into_iter().map(|(_, g)| g).collect();
            if let Some(n) = Self::limit(planned) {
                out.truncate(n);
            }
        }
        Ok(out)
    }

    /// The sum of `f` kept by index `index`.
    fn sum_of(planned: &Planned<'_, 'a>, index: &str, f: &FieldRef) -> Option<String> {
        planned.models[0].info.sums.iter().find(|s| s.field.as_deref() == Some(f.name.text.as_str()) && s.by.as_deref() == Some(index)).map(|s| s.name.clone())
    }

    /// Every sum a grouped query reads: its `SELECT`'s, then its `ORDER BY`'s.
    fn group_sums(planned: &Planned<'_, 'a>, index: &str, items: &[q::GroupItem]) -> Vec<String> {
        let mut sums: Vec<String> = items.iter().filter_map(|i| if let q::GroupItem::Sum(s) = i { Some(s.clone()) } else { None }).collect();
        for o in planned.query.order.iter().filter(|o| o.agg == Some(q::Agg::Sum)) {
            if let Some(s) = Self::sum_of(planned, index, &o.field)
                && !sums.contains(&s)
            {
                sums.push(s);
            }
        }
        sums
    }

    /// Part `i` of a key (of `n` parts) decoded as `json`: its shape and value.
    fn part(shape: &Shape, json: &J, n: usize, i: usize) -> (Shape, J) {
        if n > 1 {
            (part_shape(shape, n, i), json.get(i).cloned().unwrap_or(J::Null))
        } else {
            (shape.clone(), json.clone())
        }
    }

    /// A grouped query's groups, each as its items: their shapes (`None`: a number) and values.
    fn group_items(&self, planned: &Planned<'_, 'a>) -> Result<Vec<Vec<Cell>>, String> {
        let Some(q::Aggregate::Groups { index, items }) = &planned.plan.aggregate else { return Ok(Vec::new()) };
        let d = planned.models[0];
        let shape = self.index_shape(d, index);
        let n_parts = Self::parts(d, &KeyRef::Index(index.clone()));
        let sums = Self::group_sums(planned, index, items);
        let mut out = Vec::new();
        for g in self.groups(planned, index, items)? {
            let json = decode_key(&g.key, &shape)?;
            out.push(
                items
                    .iter()
                    .map(|i| match i {
                        q::GroupItem::Part(p) => {
                            let (s, v) = Self::part(&shape, &json, n_parts, *p);
                            (Some(s), v)
                        }
                        q::GroupItem::Count => (None, J::from(g.count)),
                        q::GroupItem::Sum(s) => (None, amount_json(sums.iter().position(|x| x == s).map_or(crate::Amount::ZERO, |j| g.totals[j]))),
                    })
                    .collect(),
            );
        }
        Ok(out)
    }

    /// A one-value query's value (a `SUM`, `MIN` or `MAX`), and its shape (`None`: a number).
    fn one_value(&self, planned: &Planned<'_, 'a>) -> Result<(Option<Shape>, J), String> {
        let (plan, d) = (&planned.plan, planned.models[0]);
        let id = d.codec.id;
        match &plan.aggregate {
            Some(q::Aggregate::Sum { sum }) => {
                let total = match &plan.access {
                    Access::Full => self.snapshot.sum_total(id, sum, &Key::default()),
                    Access::Range { key: key @ KeyRef::Index(_), range } if range.eq.len() == Self::parts(d, key) => self.snapshot.sum_total(id, sum, &Key(self.prefix(d, key, &range.eq).map_err(|e| e.message)?)),
                    access => self.key_ranges(d, access).map_err(|e| e.message)?.iter().flat_map(|r| self.snapshot.sum_groups(id, sum, r, usize::MAX)).map(|(_, t)| t).sum(),
                };
                Ok((None, amount_json(total)))
            }
            Some(q::Aggregate::End { max }) => {
                let found = match &plan.access {
                    Access::Range { key: KeyRef::PrimaryKey, range } => {
                        let range = match range.eq.first() {
                            Some(v) => KeyRange::only(&Key(self.value_key(d, &KeyRef::PrimaryKey, 0, v).map_err(|e| e.message)?)),
                            None => key_range_of_keys(self.bounds(d, &KeyRef::PrimaryKey, 0, range).map_err(|e| e.message)?),
                        };
                        let rows = if *max { self.snapshot.scan_last(id, &range, 1) } else { self.snapshot.scan_first(id, &range, 1) };
                        rows.into_iter().next().map(|(k, _)| (self.primary(d.codec), k))
                    }
                    Access::Range { key: KeyRef::Index(index), .. } | Access::Lookups { key: KeyRef::Index(index), .. } => {
                        let mut ranges = self.key_ranges(d, &plan.access).map_err(|e| e.message)?;
                        if *max {
                            ranges.reverse();
                        }
                        let shape = self.index_shape(d, index);
                        ranges.iter().find_map(|r| {
                            let e = r.clone().into();
                            let found = if *max { self.snapshot.index_scan_last(id, index, &e, 1) } else { self.snapshot.index_scan_first(id, index, &e, 1) };
                            found.into_iter().next().map(|(k, _)| (shape.clone(), k))
                        })
                    }
                    _ => return Err("`MIN` and `MAX` of the primary key take a range of it, not `IN`".into()),
                };
                Ok(match found {
                    Some((shape, k)) => {
                        let v = decode_key(&k, &shape)?;
                        (Some(shape), v)
                    }
                    None => (None, J::Null),
                })
            }
            _ => Err("not a query of one value".into()),
        }
    }

    /// `COUNT(*)`: from a number the database keeps where it can, as `select_count` does.
    fn counted(&self, planned: &Planned<'_, 'a>, limit: Option<usize>) -> Result<u64, String> {
        let (plan, d) = (&planned.plan, planned.models[0]);
        let kept = match &plan.access {
            _ if !plan.counted_by_key() => None,
            Access::Full => Some(self.snapshot.row_count(d.codec.id)),
            Access::Range { key: key @ KeyRef::Index(name), range } if range.eq.len() == Self::parts(d, key) => Some(self.snapshot.key_count(d.codec.id, name, &Key(self.prefix(d, key, &range.eq).map_err(|e| e.message)?))),
            _ => None,
        };
        let n = match kept {
            Some(n) => n,
            None => self.rows(planned, limit)?.len() as u64,
        };
        Ok(limit.map_or(n, |l| n.min(l as u64)))
    }

    fn limit(planned: &Planned<'_, 'a>) -> Option<usize> {
        match &planned.plan.limit {
            Some(Count::Number(n, _)) => Some(usize::try_from(*n).unwrap_or(usize::MAX)),
            _ => None,
        }
    }

    /// What `query` gives, as JSON: each row's models (one, but for a join), as serde writes
    /// them, with each field that isn't shown as `null`; or the fields it selects; or, for
    /// `COUNT(*)`, one row of the count. For tools and tests; the console shows
    /// [`Console::answer`]'s text.
    pub fn select_rows(&self, text: &str) -> Result<Vec<Vec<J>>, String> {
        let described = self.described();
        let planned = self.planned(text, &described).map_err(|e| underlined(text, &e))?;
        let limit = Self::limit(&planned);
        match &planned.plan.aggregate {
            Some(q::Aggregate::Count) => return Ok(vec![vec![J::from(self.counted(&planned, limit)?)]]),
            Some(q::Aggregate::Groups { .. }) => return Ok(self.group_items(&planned)?.into_iter().map(|g| g.into_iter().map(|(_, v)| v).collect()).collect()),
            Some(_) => return Ok(vec![vec![self.one_value(&planned)?.1]]),
            None => {}
        }
        let rows = self.rows(&planned, limit)?;
        if let Projection::Fields(fs) = &planned.query.projection {
            return rows.iter().map(|row| fs.iter().map(|f| self.field(&planned, row, f).map(|(_, v)| v)).collect()).collect();
        }
        Ok(rows
            .into_iter()
            .map(|row| {
                row.into_iter()
                    .zip(&planned.models)
                    .map(|(g, d)| {
                        let mut json = g.json;
                        if let J::Object(fields) = &mut json {
                            for f in d.codec.fields.fields.iter().filter(|f| withheld(f, self.show_hidden).is_some()) {
                                if let Some(v) = fields.get_mut(&f.name) {
                                    *v = J::Null;
                                }
                            }
                        }
                        json
                    })
                    .collect()
            })
            .collect())
    }

    /// What `query` gives, as text: a table of its rows, or its count. An error in the query
    /// comes back with its place underlined.
    pub(crate) fn select(&self, text: &str) -> Result<String, String> {
        let described = self.described();
        let planned = self.planned(text, &described).map_err(|e| underlined(text, &e))?;
        let limit = Self::limit(&planned);
        let note = planned.plan.warning.as_ref().map_or(String::new(), |w| format!("\n\nnote: {}", w.message));
        match &planned.plan.aggregate {
            Some(q::Aggregate::Count) => return Ok(format!("{}{note}", rows_text(self.counted(&planned, limit)?))),
            Some(q::Aggregate::Groups { .. }) => {
                let groups = self.group_items(&planned)?;
                let body = if groups.is_empty() {
                    "no groups".to_string()
                } else {
                    let heads: Vec<String> = match &planned.query.projection {
                        Projection::Aggregates(items) => items.iter().map(q::Item::text).collect(),
                        _ => Vec::new(),
                    };
                    let lines: Vec<Vec<String>> = groups.iter().map(|g| g.iter().map(|(s, v)| cell_text(s.as_ref(), v)).collect()).collect();
                    let n = groups.len();
                    format!("{}\n\n{}", table(&heads, &lines), if n == 1 { "1 group".to_string() } else { format!("{n} groups") })
                };
                return Ok(format!("{body}{note}"));
            }
            Some(_) => {
                let (shape, v) = self.one_value(&planned)?;
                return Ok(format!("{}{note}", cell_text(shape.as_ref(), &v)));
            }
            None => {}
        }
        let rows = self.rows(&planned, limit)?;
        let body = match &planned.query.projection {
            Projection::Fields(fs) => {
                if rows.is_empty() {
                    "no rows".to_string()
                } else {
                    let heads: Vec<String> = fs.iter().map(FieldRef::text).collect();
                    let mut lines = Vec::new();
                    for row in &rows {
                        let mut line = Vec::new();
                        for f in fs {
                            let (shape, value) = self.field(&planned, row, f)?;
                            line.push(value_text(&shape, &value));
                        }
                        lines.push(line);
                    }
                    format!("{}\n\n{}", table(&heads, &lines), rows_text(rows.len() as u64))
                }
            }
            _ if planned.models.len() == 1 => {
                let codec = planned.models[0].codec;
                let shown = rows.iter().map(|r| self.shown(codec, &r[0].pk, &r[0].row)).collect::<Result<_, _>>()?;
                self.listed(&ShownRows { model: codec.name.to_string(), rows: shown, more: false })
            }
            _ if rows.is_empty() => "no rows".to_string(),
            _ => {
                // Each model's fields, named by it.
                let mut heads = Vec::new();
                let mut lines: Vec<Vec<String>> = vec![Vec::new(); rows.len()];
                for (m, d) in planned.models.iter().enumerate() {
                    let mut names: Vec<String> = Vec::new();
                    let each: Vec<Vec<crate::pure::console::Shown>> = rows.iter().map(|r| shown(&d.codec.fields, &r[m].json, self.show_hidden)).collect();
                    for f in each.iter().flatten() {
                        if !names.contains(&f.name) {
                            names.push(f.name.clone());
                        }
                    }
                    for (line, fields) in lines.iter_mut().zip(&each) {
                        line.extend(names.iter().map(|n| fields.iter().find(|f| f.name == *n).map_or(String::new(), |f| f.value.to_string())));
                    }
                    heads.extend(names.iter().map(|n| format!("{}.{n}", d.info.name)));
                }
                format!("{}\n\n{}", table(&heads, &lines), rows_text(rows.len() as u64))
            }
        };
        Ok(format!("{body}{note}"))
    }

    /// The `Tx` calls that do `query` (written as in `query!`, with `{..}` holes for values),
    /// as a Rust function.
    pub(crate) fn rust(&self, text: &str) -> Result<String, String> {
        let described = self.described();
        let toks = q::lex_with_holes(text).map_err(|e| underlined(text, &e))?;
        let query = q::parse(&toks, Dialect::Macro).map_err(|e| underlined(text, &e))?;
        let infos: Vec<q::ModelInfo> = described.iter().map(|d| d.info.clone()).collect();
        let plan = q::plan(&query, &infos).map_err(|e| underlined(text, &e))?;
        let mut models = Vec::new();
        for name in std::iter::once(&plan.model).chain(plan.joins.iter().map(|j| &j.model)) {
            let Some(d) = described.iter().find(|d| d.info.name == *name) else { return Err(format!("there's no model called `{name}`")) };
            let shapes = d.codec.fields.fields.iter().map(|f| (f.query_name().to_string(), self.deep(&f.shape))).collect();
            let function_keys = d.codec.indexes.iter().filter(|i| i.by.is_some()).map(|i| (i.name.clone(), self.deep(&i.key))).collect();
            let view = self.models.view_codec(d.codec.name).map(|v| (v.of.to_string(), v.row.to_string()));
            models.push(RustModel { info: d.info.clone(), shapes, function_keys, view });
        }
        // The warning `query!` gives, but for how to allow it there.
        let note = plan.warning.as_ref().map(|w| {
            let message = w.message.split(" Allow it with").next().unwrap_or_default();
            message.split(", or allow it with").next().unwrap_or_default().to_string()
        });
        rust(text, &query, &plan, &models, note.as_deref(), self.krate)
    }

    /// How `query` reads: its plan, as `query!`'s `.explain()` gives it.
    pub(crate) fn explain(&self, text: &str) -> Result<String, String> {
        let described = self.described();
        let planned = self.planned(text, &described).map_err(|e| underlined(text, &e))?;
        let note = planned.plan.warning.as_ref().map_or(String::new(), |w| format!("\n\nnote: {}", w.message));
        Ok(format!("{}{note}", q::explain(&planned.plan)))
    }
}

/// A value a grouped or one-value query gives: its shape (`None`: a number), and the value.
type Cell = (Option<Shape>, J);

/// A group as read: its key's bytes, its count, and its totals.
struct Group {
    key: Key,
    count: u64,
    totals: Vec<crate::Amount>,
}

/// What a group is sorted by, item by item.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Ordered {
    Key(Vec<u8>),
    Count(u64),
    Total(crate::Amount),
}

/// A total as JSON: a number where one holds it, else its digits.
fn amount_json(a: crate::Amount) -> J {
    let text = a.to_string();
    text.parse::<i64>().map(J::from).or_else(|_| text.parse::<u64>().map(J::from)).unwrap_or(J::String(text))
}

/// A value of a grouped or one-value query, as text: `none` where there is no `MIN`.
fn cell_text(shape: Option<&Shape>, v: &J) -> String {
    match (shape, v) {
        (_, J::Null) => "none".to_string(),
        (Some(s), v) => value_text(s, v),
        (None, J::String(s)) => s.clone(),
        (None, v) => v.to_string(),
    }
}

