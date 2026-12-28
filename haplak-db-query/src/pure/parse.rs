//! Tokens to a [`Query`]: the grammar in the crate's documentation, and every refusal that
//! needs no model to make.

use super::lexer::{Span, Tok, TokKind};
use super::QueryError;

/// Where a query comes from, which decides what it may say.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dialect {
    /// `query!`, in Rust: values may be `{..}` holes.
    Macro,
    /// The data console's `select`: literals only, and no `INTO` (it has no Rust types).
    Console,
}

/// A name, where it was written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Name {
    pub text: String,
    pub at: Span,
}

/// A Rust path to a model or a struct: `Product`, `shop::Product`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Path {
    pub segments: Vec<Name>,
}

impl Path {
    /// Its last segment: the type's own name.
    pub fn name(&self) -> &str {
        &self.segments.last().expect("a path has a segment").text
    }

    pub fn at(&self) -> Span {
        let (first, last) = (&self.segments[0], self.segments.last().expect("a path has a segment"));
        first.at.to(last.at)
    }

    pub fn text(&self) -> String {
        self.segments.iter().map(|s| s.text.as_str()).collect::<Vec<_>>().join("::")
    }
}

/// A field, perhaps with its model: `stock`, `Order.customer`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FieldRef {
    pub model: Option<Name>,
    pub name: Name,
}

impl FieldRef {
    pub fn at(&self) -> Span {
        self.model.as_ref().map_or(self.name.at, |m| m.at.to(self.name.at))
    }

    pub fn text(&self) -> String {
        match &self.model {
            Some(m) => format!("{}.{}", m.text, self.name.text),
            None => self.name.text.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Literal {
    /// As written: `-5`, `1.5`.
    Number(String),
    Str(String),
    Bool(bool),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Value {
    Literal(Literal, Span),
    /// A `{rust_expr}` of `query!`: which one, and its text.
    Hole { index: usize, text: String, at: Span },
}

impl Value {
    pub fn at(&self) -> Span {
        match self {
            Value::Literal(_, at) | Value::Hole { at, .. } => *at,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CmpOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

impl CmpOp {
    pub fn text(self) -> &'static str {
        match self {
            CmpOp::Eq => "=",
            CmpOp::Ne => "!=",
            CmpOp::Lt => "<",
            CmpOp::Le => "<=",
            CmpOp::Gt => ">",
            CmpOp::Ge => ">=",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Expr {
    Or(Box<Expr>, Box<Expr>),
    And(Box<Expr>, Box<Expr>),
    Not(Box<Expr>, Span),
    Cmp { field: FieldRef, op: CmpOp, value: Value },
    Between { field: FieldRef, low: Value, high: Value },
    /// `IN (a, b)`, or `IN {list}` (one hole).
    In { field: FieldRef, values: Vec<Value> },
    InHole { field: FieldRef, hole: Value },
    /// `LIKE "abc%"`: the prefix, without its `%`.
    Like { field: FieldRef, prefix: String, at: Span },
    IsNull { field: FieldRef, not: bool },
    /// A bool field by itself: `WHERE admin`.
    Field(FieldRef),
}

impl Expr {
    /// Each field it names, in the order written.
    pub fn fields(&self) -> Vec<&FieldRef> {
        match self {
            Expr::Or(a, b) | Expr::And(a, b) => {
                let mut v = a.fields();
                v.extend(b.fields());
                v
            }
            Expr::Not(e, _) => e.fields(),
            Expr::Cmp { field, .. } | Expr::Between { field, .. } | Expr::In { field, .. } | Expr::InHole { field, .. } | Expr::Like { field, .. } | Expr::IsNull { field, .. } | Expr::Field(field) => vec![field],
        }
    }

    /// Its terms joined by `AND` at the top, in the order written.
    pub fn and_terms(&self) -> Vec<&Expr> {
        match self {
            Expr::And(a, b) => {
                let mut v = a.and_terms();
                v.extend(b.and_terms());
                v
            }
            other => vec![other],
        }
    }
}

/// An aggregate: what a query adds up, from numbers the database keeps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Agg {
    /// `COUNT(*)`.
    Count,
    Sum,
    Min,
    Max,
}

impl Agg {
    pub fn text(self) -> &'static str {
        match self {
            Agg::Count => "COUNT",
            Agg::Sum => "SUM",
            Agg::Min => "MIN",
            Agg::Max => "MAX",
        }
    }

    fn from_word(w: &str) -> Option<Agg> {
        Some(match w {
            "COUNT" => Agg::Count,
            "SUM" => Agg::Sum,
            "MIN" => Agg::Min,
            "MAX" => Agg::Max,
            _ => return None,
        })
    }
}

/// One thing a query that adds up gives: a grouped field, or an aggregate of a field
/// (`COUNT(*)`'s field is named `*`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub agg: Option<Agg>,
    pub field: FieldRef,
    /// The whole item, `SUM(total_pence)`.
    pub at: Span,
}

impl Item {
    /// As written: `customer`, `COUNT(*)`, `SUM(total_pence)`.
    pub fn text(&self) -> String {
        match self.agg {
            Some(a) => format!("{}({})", a.text(), self.field.text()),
            None => self.field.text(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Projection {
    /// `*`, or no `SELECT` at all: whole rows.
    All,
    Fields(Vec<FieldRef>),
    /// A query that adds up (`GROUP BY`, or one aggregate): its items, as written.
    Aggregates(Vec<Item>),
}

impl Projection {
    /// Whether it adds up.
    pub fn adds_up(&self) -> bool {
        matches!(self, Projection::Aggregates(_))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Join {
    pub model: Path,
    /// `ON left = right`, if given: without it, the one reference that links the joined model
    /// with one already in the query decides it (see [`plan`](super::plan::plan)).
    pub on: Option<(FieldRef, FieldRef)>,
    pub at: Span,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OrderItem {
    /// The field, or the aggregate's field (`*` for `COUNT(*)`).
    pub field: FieldRef,
    pub desc: bool,
    /// `ORDER BY SUM(quantity)`: only in a grouped query.
    pub agg: Option<Agg>,
}

impl OrderItem {
    /// What it orders by, as written: `name`, `SUM(quantity)`.
    pub fn text(&self) -> String {
        match self.agg {
            Some(a) => format!("{}({})", a.text(), self.field.text()),
            None => self.field.text(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Count {
    Number(u64, Span),
    Hole { index: usize, text: String, at: Span },
}

/// A parsed query: what it says, not yet how to read it ([`plan`](super::plan::plan)).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Query {
    pub projection: Projection,
    pub into: Option<Path>,
    pub from: Path,
    pub use_index: Option<Name>,
    pub joins: Vec<Join>,
    /// The `WHERE`'s span, and what follows it.
    pub filter: Option<(Span, Expr)>,
    /// The `GROUP BY`'s span, and its fields.
    pub group: Option<(Span, Vec<FieldRef>)>,
    pub order: Vec<OrderItem>,
    /// The `LIMIT`'s span, and the count.
    pub limit: Option<(Span, Count)>,
}

const KEYWORDS: [&str; 30] = [
    "SELECT", "INTO", "FROM", "USE", "INDEX", "JOIN", "ON", "WHERE", "ORDER", "BY", "ASC", "DESC", "LIMIT", "AND", "OR", "NOT", "BETWEEN", "IN", "LIKE", "IS", "NULL", "COUNT", "TRUE", "FALSE",
    "OFFSET", "AS", "GROUP", "SUM", "MIN", "MAX",
];

/// What SQL has that this language leaves out on purpose, and what to write instead.
const LEFT_OUT: [(&str, &str); 5] = [
    ("OFFSET", "there's no `OFFSET`, which reads rows only to throw them away: page with `.after(&last)`"),
    ("HAVING", "there's no `HAVING`: keep the groups you want in Rust"),
    ("AVG", "there's no `AVG`: divide a `SUM` by a `COUNT(*)` in Rust"),
    ("UNION", "there's no `UNION`: run two queries"),
    ("LEFT", "joins are inner joins only"),
];

struct Parser<'a> {
    toks: &'a [Tok],
    at: usize,
    dialect: Dialect,
    /// The end of the input, for errors there.
    end: Span,
}

/// A [`Query`] from its tokens.
pub fn parse(toks: &[Tok], dialect: Dialect) -> Result<Query, QueryError> {
    let end = toks.last().map_or(Span::default(), |t| Span::new(t.at.end, t.at.end));
    let mut p = Parser { toks, at: 0, dialect, end };
    let q = p.query()?;
    if let Some(t) = p.peek() {
        return Err(p.unexpected(t, "the end of the query"));
    }
    check(&q, dialect)?;
    Ok(q)
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<&'a Tok> {
        self.toks.get(self.at)
    }

    fn peek_at(&self, n: usize) -> Option<&'a Tok> {
        self.toks.get(self.at + n)
    }

    fn next(&mut self) -> Option<&'a Tok> {
        let t = self.toks.get(self.at);
        self.at += t.is_some() as usize;
        t
    }

    /// Whether the next token is keyword `kw`, taking it if so. A lower-case `kw` is an error:
    /// keywords are in capitals.
    fn eat_kw(&mut self, kw: &str) -> Result<bool, QueryError> {
        match self.peek().map(|t| (&t.kind, t.at)) {
            Some((TokKind::Word(w), _)) if w == kw => {
                self.at += 1;
                Ok(true)
            }
            Some((TokKind::Word(w), at)) if w.eq_ignore_ascii_case(kw) && self.keyword_here(kw) => Err(QueryError::new(format!("keywords are in capitals: write `{kw}`, not `{w}`"), at)),
            _ => Ok(false),
        }
    }

    /// Whether a lower-case `kw` here can only have been meant as the keyword: not where a
    /// field or model may be named, as one may be called `limit` or `order`.
    fn keyword_here(&self, kw: &str) -> bool {
        // A field is followed by an operator, `.`, `,` or a keyword; a keyword written in lower
        // case is followed by something else.
        !matches!(kw, "ASC" | "DESC") || self.peek_at(1).is_none()
    }

    fn expect_kw(&mut self, kw: &str, what: &str) -> Result<(), QueryError> {
        if self.eat_kw(kw)? {
            return Ok(());
        }
        Err(match self.peek() {
            Some(t) => self.unexpected(t, what),
            None => QueryError::new(format!("the query ends where it needs {what}"), self.end),
        })
    }

    fn eat_punct(&mut self, p: &str) -> bool {
        if matches!(self.peek(), Some(Tok { kind: TokKind::Punct(q), .. }) if *q == p) {
            self.at += 1;
            true
        } else {
            false
        }
    }

    fn expect_punct(&mut self, p: &str, what: &str) -> Result<Span, QueryError> {
        let at = self.peek().map(|t| t.at);
        if self.eat_punct(p) {
            return Ok(at.unwrap_or_default());
        }
        Err(match self.peek() {
            Some(t) => self.unexpected(t, what),
            None => QueryError::new(format!("the query ends where it needs {what}"), self.end),
        })
    }

    /// An error for token `t`, where `wanted` was: with advice if it's a keyword in lower
    /// case, or something SQL has that this language doesn't.
    fn unexpected(&self, t: &Tok, wanted: &str) -> QueryError {
        if let TokKind::Word(w) = &t.kind {
            let upper = w.to_ascii_uppercase();
            if let Some((_, why)) = LEFT_OUT.iter().find(|(k, _)| *k == upper) {
                return QueryError::new(*why, t.at);
            }
            if upper != *w && KEYWORDS.contains(&upper.as_str()) {
                return QueryError::new(format!("keywords are in capitals: write `{upper}`, not `{w}`"), t.at);
            }
        }
        QueryError::new(format!("expected {wanted}, found {}", describe(&t.kind)), t.at)
    }

    /// A name that isn't a keyword.
    fn name(&mut self, what: &str) -> Result<Name, QueryError> {
        match self.peek() {
            Some(Tok { kind: TokKind::Word(w), at }) if !KEYWORDS.contains(&w.as_str()) => {
                self.at += 1;
                Ok(Name { text: w.clone(), at: *at })
            }
            Some(t) => Err(self.unexpected(t, what)),
            None => Err(QueryError::new(format!("the query ends where it needs {what}"), self.end)),
        }
    }

    fn path(&mut self, what: &str) -> Result<Path, QueryError> {
        let mut segments = vec![self.name(what)?];
        while self.eat_punct("::") {
            segments.push(self.name("the rest of the path")?);
        }
        Ok(Path { segments })
    }

    fn field(&mut self) -> Result<FieldRef, QueryError> {
        let first = self.name("a field")?;
        if self.eat_punct(".") {
            let name = self.name("a field, after the model's name")?;
            return Ok(FieldRef { model: Some(first), name });
        }
        Ok(FieldRef { model: None, name: first })
    }

    fn query(&mut self) -> Result<Query, QueryError> {
        let mut projection = Projection::All;
        let mut into = None;
        if self.eat_kw("SELECT")? {
            projection = self.projection()?;
            if self.eat_kw("INTO")? {
                into = Some(self.path("a struct to fill, after `INTO`")?);
            }
        }
        self.expect_kw("FROM", "`FROM` and a model (or `SELECT` first)")?;
        let from = self.path("a model, after `FROM`")?;
        let mut use_index = None;
        if self.eat_kw("USE")? {
            self.expect_kw("INDEX", "`INDEX`, after `USE`")?;
            self.expect_punct("(", "`(`, after `USE INDEX`")?;
            use_index = Some(self.name("an index's name")?);
            self.expect_punct(")", "`)`, after the index's name")?;
        }
        let mut joins = Vec::new();
        loop {
            let start = self.peek().map(|t| t.at);
            if !self.eat_kw("JOIN")? {
                break;
            }
            let model = self.path("a model, after `JOIN`")?;
            let mut at = start.unwrap_or_default().to(model.at());
            let on = if self.eat_kw("ON")? {
                let left = self.field()?;
                self.expect_punct("=", "`=`: a join matches one field to another")?;
                let right = self.field()?;
                at = at.to(right.at());
                Some((left, right))
            } else {
                None
            };
            joins.push(Join { model, on, at });
        }
        let mut filter = None;
        if let Some(at) = self.peek().map(|t| t.at)
            && self.eat_kw("WHERE")?
        {
            filter = Some((at, self.or()?));
        }
        let mut group = None;
        if let Some(at) = self.peek().map(|t| t.at)
            && self.eat_kw("GROUP")?
        {
            self.expect_kw("BY", "`BY`, after `GROUP`")?;
            let mut fields = vec![self.field()?];
            while self.eat_punct(",") {
                fields.push(self.field()?);
            }
            group = Some((at, fields));
        }
        let mut order = Vec::new();
        if self.eat_kw("ORDER")? {
            self.expect_kw("BY", "`BY`, after `ORDER`")?;
            loop {
                let item = self.item()?;
                let desc = if self.eat_kw("DESC")? {
                    true
                } else {
                    self.eat_kw("ASC")?;
                    false
                };
                order.push(OrderItem { field: item.field, desc, agg: item.agg });
                if !self.eat_punct(",") {
                    break;
                }
            }
        }
        let mut limit = None;
        if let Some(at) = self.peek().map(|t| t.at)
            && self.eat_kw("LIMIT")?
        {
            limit = Some((at, self.count()?));
        }
        let projection = match projection {
            // `GROUP BY` with only fields selected still adds up: it gives the groups.
            Projection::Fields(fs) if group.is_some() => Projection::Aggregates(fs.into_iter().map(|f| Item { agg: None, at: f.at(), field: f }).collect()),
            p => p,
        };
        Ok(Query { projection, into, from, use_index, joins, filter, group, order, limit })
    }

    fn projection(&mut self) -> Result<Projection, QueryError> {
        if self.eat_punct("*") {
            return Ok(Projection::All);
        }
        let mut items = vec![self.item()?];
        while self.eat_punct(",") {
            items.push(self.item()?);
        }
        if items.iter().any(|i| i.agg.is_some()) {
            return Ok(Projection::Aggregates(items));
        }
        Ok(Projection::Fields(items.into_iter().map(|i| i.field).collect()))
    }

    /// A field, or an aggregate of one: `name`, `COUNT(*)`, `SUM(total_pence)`.
    fn item(&mut self) -> Result<Item, QueryError> {
        let agg = match (self.peek(), self.peek_at(1)) {
            (Some(t @ Tok { kind: TokKind::Word(w), .. }), Some(Tok { kind: TokKind::Punct("("), .. })) => match Agg::from_word(&w.to_ascii_uppercase()) {
                Some(a) => Some((a, w.clone())),
                None if LEFT_OUT.iter().any(|(k, _)| *k == w.to_ascii_uppercase()) => return Err(self.unexpected(t, "")),
                None => return Err(QueryError::new(format!("there's no `{w}(..)`: a query adds up with `COUNT(*)`, `SUM`, `MIN` and `MAX`"), t.at)),
            },
            _ => None,
        };
        let Some((agg, word)) = agg else {
            let field = self.field()?;
            return Ok(Item { agg: None, at: field.at(), field });
        };
        let start = self.next().expect("peeked").at;
        if word != agg.text() {
            return Err(QueryError::new(format!("keywords are in capitals: write `{}`, not `{word}`", agg.text()), start));
        }
        self.expect_punct("(", "`(`")?;
        let field = if agg == Agg::Count {
            let star = self.expect_punct("*", "`*`: only `COUNT(*)` is counted")?;
            FieldRef { model: None, name: Name { text: "*".into(), at: star } }
        } else {
            self.field()?
        };
        let end = self.expect_punct(")", "`)`")?;
        Ok(Item { agg: Some(agg), field, at: start.to(end) })
    }

    fn count(&mut self) -> Result<Count, QueryError> {
        match self.next() {
            Some(Tok { kind: TokKind::Number(n), at }) => n.parse().map(|n| Count::Number(n, *at)).map_err(|_| QueryError::new("a `LIMIT` is a whole number, 0 or more", *at)),
            Some(Tok { kind: TokKind::Hole { index, text }, at }) => Ok(Count::Hole { index: *index, text: text.clone(), at: *at }),
            Some(t) => Err(self.unexpected(t, "a number of rows, after `LIMIT`")),
            None => Err(QueryError::new("the query ends where it needs a number of rows, after `LIMIT`", self.end)),
        }
    }

    fn or(&mut self) -> Result<Expr, QueryError> {
        let mut e = self.and()?;
        while self.eat_kw("OR")? {
            e = Expr::Or(Box::new(e), Box::new(self.and()?));
        }
        Ok(e)
    }

    fn and(&mut self) -> Result<Expr, QueryError> {
        let mut e = self.not()?;
        while self.eat_kw("AND")? {
            e = Expr::And(Box::new(e), Box::new(self.not()?));
        }
        Ok(e)
    }

    fn not(&mut self) -> Result<Expr, QueryError> {
        if let Some(at) = self.peek().map(|t| t.at)
            && self.eat_kw("NOT")?
        {
            return Ok(Expr::Not(Box::new(self.not()?), at));
        }
        self.term()
    }

    fn term(&mut self) -> Result<Expr, QueryError> {
        if self.eat_punct("(") {
            let e = self.or()?;
            self.expect_punct(")", "`)`")?;
            return Ok(e);
        }
        let field = self.field()?;
        if let Some(op) = self.cmp_op() {
            let value = self.value()?;
            return Ok(Expr::Cmp { field, op, value });
        }
        if self.eat_kw("BETWEEN")? {
            let low = self.value()?;
            self.expect_kw("AND", "`AND`, between the two ends of a `BETWEEN`")?;
            let high = self.value()?;
            return Ok(Expr::Between { field, low, high });
        }
        if let Some(at) = self.peek().map(|t| t.at)
            && self.eat_kw("NOT")?
        {
            // `x NOT IN (..)`, `x NOT LIKE ..`, `x NOT BETWEEN ..`, as `NOT (x IN (..))`.
            let inner = self.after_field(field)?;
            return Ok(Expr::Not(Box::new(inner), at));
        }
        self.after_field(field)
    }

    /// `IN`, `LIKE`, `IS [NOT] NULL`, or nothing (a bool field), after the field.
    fn after_field(&mut self, field: FieldRef) -> Result<Expr, QueryError> {
        if self.eat_kw("IN")? {
            if let Some(Tok { kind: TokKind::Hole { index, text }, at }) = self.peek() {
                self.at += 1;
                return Ok(Expr::InHole { field, hole: Value::Hole { index: *index, text: text.clone(), at: *at } });
            }
            self.expect_punct("(", "`(` and a list of values, after `IN`")?;
            let mut values = vec![self.value()?];
            while self.eat_punct(",") {
                values.push(self.value()?);
            }
            self.expect_punct(")", "`)`, after the list of values")?;
            return Ok(Expr::In { field, values });
        }
        if self.eat_kw("BETWEEN")? {
            let low = self.value()?;
            self.expect_kw("AND", "`AND`, between the two ends of a `BETWEEN`")?;
            let high = self.value()?;
            return Ok(Expr::Between { field, low, high });
        }
        if self.eat_kw("LIKE")? {
            return match self.next() {
                Some(Tok { kind: TokKind::Str(s), at }) => {
                    let prefix = s.strip_suffix('%').filter(|p| !p.contains('%'));
                    match prefix {
                        Some(p) => Ok(Expr::Like { field, prefix: p.to_string(), at: *at }),
                        None => Err(QueryError::new("`LIKE` takes a prefix and a `%` at its end, as `\"brown%\"`: it reads a range of keys, so can't match in the middle", *at)),
                    }
                }
                Some(t) => Err(self.unexpected(t, "a string ending in `%`, after `LIKE`")),
                None => Err(QueryError::new("the query ends where it needs a string, after `LIKE`", self.end)),
            };
        }
        if self.eat_kw("IS")? {
            let not = self.eat_kw("NOT")?;
            self.expect_kw("NULL", "`NULL`, after `IS`")?;
            return Ok(Expr::IsNull { field, not });
        }
        Ok(Expr::Field(field))
    }

    fn cmp_op(&mut self) -> Option<CmpOp> {
        let op = match self.peek()?.kind {
            TokKind::Punct("=") => CmpOp::Eq,
            TokKind::Punct("!=") => CmpOp::Ne,
            TokKind::Punct("<") => CmpOp::Lt,
            TokKind::Punct("<=") => CmpOp::Le,
            TokKind::Punct(">") => CmpOp::Gt,
            TokKind::Punct(">=") => CmpOp::Ge,
            _ => return None,
        };
        self.at += 1;
        Some(op)
    }

    fn value(&mut self) -> Result<Value, QueryError> {
        let Some(t) = self.next() else {
            return Err(QueryError::new("the query ends where it needs a value", self.end));
        };
        Ok(match &t.kind {
            TokKind::Number(n) => Value::Literal(Literal::Number(n.clone()), t.at),
            TokKind::Str(s) => Value::Literal(Literal::Str(s.clone()), t.at),
            TokKind::Hole { index, text } => Value::Hole { index: *index, text: text.clone(), at: t.at },
            TokKind::Word(w) if w == "TRUE" => Value::Literal(Literal::Bool(true), t.at),
            TokKind::Word(w) if w == "FALSE" => Value::Literal(Literal::Bool(false), t.at),
            TokKind::Word(w) if w == "NULL" => {
                return Err(QueryError::new("nothing equals `NULL` in SQL, and `None` is a value in Rust: write `IS NULL` or `IS NOT NULL`", t.at));
            }
            TokKind::Word(w) if self.dialect == Dialect::Macro && !KEYWORDS.contains(&w.as_str()) => {
                return Err(QueryError::new(format!("a value is a literal or a `{{..}}` hole: write `{{{w}}}` for the Rust variable"), t.at));
            }
            _ => {
                self.at -= 1;
                return Err(self.unexpected(t, "a value"));
            }
        })
    }
}

fn describe(k: &TokKind) -> String {
    match k {
        TokKind::Word(w) => format!("`{w}`"),
        TokKind::Number(n) => format!("the number {n}"),
        TokKind::Str(s) => format!("the string \"{s}\""),
        TokKind::Hole { text, .. } => format!("`{{{text}}}`"),
        TokKind::Punct(p) => format!("`{p}`"),
    }
}

/// The refusals that need the whole query, but no model.
fn check(q: &Query, dialect: Dialect) -> Result<(), QueryError> {
    check_aggregates(q)?;
    if let Some(into) = &q.into {
        if dialect == Dialect::Console {
            return Err(QueryError::new("the console has no Rust types to fill: leave out `INTO`", into.at()));
        }
        if !matches!(q.projection, Projection::Fields(_)) {
            return Err(QueryError::new("`INTO` fills a struct from a list of fields: name them (`SELECT * ` gives the model itself)", into.at()));
        }
    }
    let mut fields: Vec<&FieldRef> = Vec::new();
    if let Projection::Fields(fs) = &q.projection {
        fields.extend(fs);
    }
    for (left, right) in q.joins.iter().filter_map(|j| j.on.as_ref()) {
        fields.push(left);
        fields.push(right);
    }
    if let Some((_, e)) = &q.filter {
        fields.extend(e.fields());
    }
    fields.extend(q.order.iter().map(|o| &o.field));
    if !q.joins.is_empty() {
        if let Some(f) = fields.iter().find(|f| f.model.is_none()) {
            return Err(QueryError::new(format!("with a `JOIN`, write each field with its model: `{}.{}`", q.from.name(), f.name.text), f.at()));
        }
        if q.into.is_some()
            && let Projection::Fields(fs) = &q.projection
        {
            for (i, f) in fs.iter().enumerate() {
                if fs[..i].iter().any(|g| g.name.text == f.name.text) {
                    return Err(QueryError::new(format!("two fields called `{}` can't both fill one struct", f.name.text), f.at()));
                }
            }
        }
    }
    Ok(())
}

/// What a query that adds up may say: one aggregate, or a `GROUP BY`'s fields and its counts
/// and sums; never with a `JOIN` or `INTO`.
fn check_aggregates(q: &Query) -> Result<(), QueryError> {
    let Projection::Aggregates(items) = &q.projection else {
        if let Some((at, _)) = &q.group {
            return Err(QueryError::new("a grouped query names what it gives: `SELECT` its `GROUP BY` fields, and `COUNT(*)` or `SUM`s", *at));
        }
        if let Some(o) = q.order.iter().find(|o| o.agg.is_some()) {
            return Err(QueryError::new(format!("`ORDER BY {}` orders groups: it needs a `GROUP BY`", o.text()), o.field.at()));
        }
        return Ok(());
    };
    // `COUNT(*)` alone counts the rows the query finds, joined or not, as `select_count` does.
    let counts_rows = q.group.is_none() && items.len() == 1 && items[0].agg == Some(Agg::Count);
    if let Some(j) = q.joins.first()
        && !counts_rows
    {
        return Err(QueryError::new("a query that adds up reads one model's kept counts and sums, so it can't `JOIN`", j.at));
    }
    if let Some(into) = &q.into {
        return Err(QueryError::new("a query that adds up gives tuples (or one value): leave out `INTO`", into.at()));
    }
    let Some((_, group)) = &q.group else {
        // One value.
        if items.len() > 1 || items[0].agg.is_none() {
            let other = items.iter().find(|i| i.agg.is_none()).unwrap_or(&items[1]);
            return Err(QueryError::new(format!("without `GROUP BY`, a query that adds up gives one value: select one aggregate, or `GROUP BY` `{}`", other.field.text()), other.at));
        }
        if let Some(o) = q.order.first() {
            return Err(QueryError::new("one value has no order: leave out `ORDER BY`", o.field.at()));
        }
        // `COUNT(*)` may stop counting at a `LIMIT`, as `select_count` does.
        if let Some((at, _)) = &q.limit
            && items[0].agg != Some(Agg::Count)
        {
            return Err(QueryError::new("one value needs no `LIMIT`", *at));
        }
        return Ok(());
    };
    for (i, f) in group.iter().enumerate() {
        if group[..i].iter().any(|g| g.text() == f.text()) {
            return Err(QueryError::new(format!("`{}` is grouped twice", f.text()), f.at()));
        }
    }
    let grouped = |f: &FieldRef| group.iter().any(|g| g.text() == f.text());
    for i in items {
        match i.agg {
            None if !grouped(&i.field) => {
                return Err(QueryError::new(format!("`{}` isn't grouped: a grouped query gives its `GROUP BY` fields, `COUNT(*)` and `SUM`s", i.field.text()), i.at));
            }
            Some(a @ (Agg::Min | Agg::Max)) => {
                return Err(QueryError::new(format!("`{}` isn't kept for each group: a grouped query gives `COUNT(*)` and `SUM`s", a.text()), i.at));
            }
            _ => {}
        }
    }
    for o in &q.order {
        match o.agg {
            None if !grouped(&o.field) => return Err(QueryError::new(format!("`{}` isn't grouped, so groups can't be ordered by it", o.field.text()), o.field.at())),
            Some(a @ (Agg::Min | Agg::Max)) => return Err(QueryError::new(format!("`{}` isn't kept for each group, so groups can't be ordered by it", a.text()), o.field.at())),
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pure::lexer::lex;

    fn console(text: &str) -> Result<Query, QueryError> {
        parse(&lex(text).unwrap(), Dialect::Console)
    }

    /// Tokens as `query!` makes them: `{x}` becomes a hole (a stand-in for the macro's own
    /// conversion of its tokens).
    fn rust(text: &str) -> Result<Query, QueryError> {
        let mut toks = Vec::new();
        let mut rest = text;
        let mut offset = 0;
        let mut index = 0;
        while let Some(open) = rest.find('{') {
            let close = open + rest[open..].find('}').unwrap();
            toks.extend(lex(&rest[..open]).unwrap().into_iter().map(|mut t| {
                t.at = Span::new(t.at.start + offset, t.at.end + offset);
                t
            }));
            toks.push(Tok::new(TokKind::Hole { index, text: rest[open + 1..close].to_string() }, Span::new(offset + open, offset + close + 1)));
            index += 1;
            offset += close + 1;
            rest = &rest[close + 1..];
        }
        toks.extend(lex(rest).unwrap().into_iter().map(|mut t| {
            t.at = Span::new(t.at.start + offset, t.at.end + offset);
            t
        }));
        parse(&toks, Dialect::Macro)
    }

    fn refused(r: Result<Query, QueryError>, why: &str) -> QueryError {
        let e = r.expect_err("refused");
        assert!(e.message.contains(why), "{e:?}");
        e
    }

    #[test]
    fn every_clause_parses() {
        let q = rust("SELECT name, price_pence INTO prices::Row FROM shop::Product USE INDEX (on_sale) WHERE stock <= {low} AND NOT discontinued ORDER BY name DESC, id LIMIT {want}").unwrap();
        assert_eq!(q.from.text(), "shop::Product");
        assert_eq!(q.into.as_ref().map(Path::text), Some("prices::Row".into()));
        assert_eq!(q.use_index.as_ref().map(|n| n.text.as_str()), Some("on_sale"));
        assert!(matches!(&q.projection, Projection::Fields(f) if f.len() == 2));
        let (_, e) = q.filter.as_ref().unwrap();
        assert_eq!(e.and_terms().len(), 2);
        assert!(matches!(e.and_terms()[0], Expr::Cmp { op: CmpOp::Le, value: Value::Hole { text, .. }, .. } if text == "low"));
        assert!(matches!(e.and_terms()[1], Expr::Not(inner, _) if matches!(**inner, Expr::Field(_))));
        assert_eq!(q.order.iter().map(|o| (o.field.text(), o.desc)).collect::<Vec<_>>(), vec![("name".into(), true), ("id".into(), false)]);
        assert!(matches!(q.limit, Some((_, Count::Hole { .. }))));
        let q = console(r#"FROM Order JOIN User ON Order.customer = User.id WHERE Order.total BETWEEN 1 AND 9 OR (User.name LIKE "Ann%" AND User.email IS NOT NULL) ORDER BY Order.id LIMIT 3"#).unwrap();
        assert_eq!(q.joins.len(), 1);
        assert!(q.joins[0].on.is_some());
        assert!(matches!(q.filter, Some((_, Expr::Or(..)))));
        // `ON` may be left out (the planner finds the reference).
        let q = console("FROM Order JOIN User JOIN Shop WHERE User.admin").unwrap();
        assert_eq!(q.joins.iter().map(|j| (j.model.text(), j.on.is_none())).collect::<Vec<_>>(), vec![("User".into(), true), ("Shop".into(), true)]);
        assert_eq!(q.joins[0].at, Span::new(11, 20));
        let q = console("SELECT COUNT(*) FROM Product WHERE code IN (\"a\", \"b\") AND x NOT IN (1) AND n != -2 AND y > 1.5 AND z = TRUE").unwrap();
        assert!(matches!(&q.projection, Projection::Aggregates(i) if i.len() == 1 && i[0].agg == Some(Agg::Count) && i[0].field.text() == "*"));
        assert_eq!(q.filter.unwrap().1.and_terms().len(), 5);
        // Fields may be called what keywords are, in lower case.
        let q = console("FROM Item WHERE limit < 3 AND order = 2 ORDER BY order DESC LIMIT 1").unwrap();
        assert_eq!(q.order[0].field.text(), "order");
        assert!(matches!(rust("FROM Item WHERE id IN {ids}").unwrap().filter, Some((_, Expr::InHole { .. }))));
    }

    #[test]
    fn every_refusal_says_why_and_where() {
        let e = refused(console("from Product"), "capitals: write `FROM`");
        assert_eq!(e.at, Span::new(0, 4));
        refused(console("FROM Product where stock < 3"), "capitals: write `WHERE`");
        refused(console("FROM Product WHERE stock < 3 limit 2"), "capitals: write `LIMIT`");
        refused(console("FROM Product WHERE deleted_at = NULL"), "IS NULL");
        refused(console("FROM Product LIMIT 10 OFFSET 20"), "`.after(&last)`");
        refused(console("FROM Product WHERE a = 1 GROUP BY a"), "names what it gives");
        refused(console("FROM Product HAVING a = 1"), "no `HAVING`");
        refused(console("FROM Order LEFT JOIN User ON Order.customer = User.id"), "inner joins only");
        refused(console(r#"FROM Product WHERE name LIKE "%pot""#), "a prefix");
        refused(console(r#"FROM Product WHERE name LIKE "a%b%""#), "a prefix");
        refused(console(r#"FROM Product WHERE name LIKE "abc""#), "a prefix");
        refused(console("SELECT name INTO Row FROM Product"), "no Rust types");
        refused(rust("SELECT * INTO Row FROM Product"), "list of fields");
        refused(rust("FROM Product WHERE stock < low"), "`{low}`");
        refused(console("FROM Order JOIN User ON customer = User.id"), "with its model: `Order.customer`");
        refused(console("FROM Order JOIN User ON Order.customer = User.id WHERE total > 1"), "`Order.total`");
        refused(rust("SELECT Order.id, User.id INTO Row FROM Order JOIN User ON Order.customer = User.id"), "two fields called `id`");
        refused(console("FROM Order JOIN User ON Order.customer < User.id"), "`=`: a join");
        refused(console("FROM"), "ends where it needs a model");
        refused(console("WHERE x = 1"), "`FROM`");
        refused(console("FROM Product WHERE"), "ends where it needs a field");
        refused(console("FROM Product WHERE x ="), "ends where it needs a value");
        refused(console("FROM Product LIMIT -1"), "whole number");
        refused(console("FROM Product LIMIT many"), "a number of rows");
        refused(console("FROM Product extra"), "expected the end of the query, found `extra`");
        refused(console("FROM Product WHERE (a = 1"), "`)`");
        refused(console("FROM Product USE INDEX on_sale"), "`(`");
        refused(console("FROM Product ORDER stock"), "`BY`");
        refused(console("FROM Product WHERE a BETWEEN 1 2"), "`AND`, between");
        refused(console("FROM Product WHERE a IS 1"), "`NULL`");
    }

    fn items(q: &Query) -> Vec<String> {
        match &q.projection {
            Projection::Aggregates(items) => items.iter().map(Item::text).collect(),
            p => panic!("{p:?}"),
        }
    }

    #[test]
    fn aggregates_parse() {
        let q = rust("SELECT customer, COUNT(*), SUM(total_pence) FROM Order WHERE customer >= {from} GROUP BY customer ORDER BY SUM(total_pence) DESC, customer LIMIT {n}").unwrap();
        assert_eq!(items(&q), ["customer", "COUNT(*)", "SUM(total_pence)"]);
        let (_, group) = q.group.as_ref().unwrap();
        assert_eq!(group.iter().map(FieldRef::text).collect::<Vec<_>>(), ["customer"]);
        assert_eq!(q.order.iter().map(|o| (o.text(), o.desc)).collect::<Vec<_>>(), [("SUM(total_pence)".into(), true), ("customer".into(), false)]);
        let Projection::Aggregates(i) = &q.projection else { unreachable!() };
        assert_eq!(i[2].at, Span::new(27, 43));
        // A grouped query may give only its groups, and its items in any order.
        assert_eq!(items(&console("SELECT shelf, aisle FROM Product GROUP BY aisle, shelf").unwrap()), ["shelf", "aisle"]);
        assert_eq!(items(&console("SELECT COUNT(*), category FROM Product GROUP BY category ORDER BY COUNT(*)").unwrap()), ["COUNT(*)", "category"]);
        // One value.
        for (text, item) in [("SELECT COUNT(*) FROM Product", "COUNT(*)"), ("SELECT SUM(stock) FROM Product", "SUM(stock)"), ("SELECT MIN(price) FROM Product", "MIN(price)"), ("SELECT MAX(Product.price) FROM Product", "MAX(Product.price)")] {
            let q = rust(text).unwrap();
            assert_eq!(items(&q), [item]);
            assert!(q.group.is_none());
        }
        // Fields may still be called `sum` or `count`, without a `(`.
        let q = console("SELECT sum, count FROM Tally ORDER BY count").unwrap();
        assert!(matches!(&q.projection, Projection::Fields(f) if f.len() == 2));
    }

    #[test]
    fn aggregates_are_refused_where_they_make_no_sense() {
        refused(console("SELECT sum(stock) FROM Product"), "capitals: write `SUM`");
        refused(console("SELECT COUNT(id) FROM Product"), "only `COUNT(*)`");
        refused(console("SELECT SUM(*) FROM Product"), "a field");
        refused(console("SELECT COUNT(*), SUM(stock) FROM Product"), "one value");
        refused(console("SELECT category, COUNT(*) FROM Product"), "`GROUP BY` `category`");
        refused(console("SELECT COUNT(*) FROM Product ORDER BY name"), "no order");
        refused(console("SELECT SUM(stock) FROM Product LIMIT 1"), "no `LIMIT`");
        assert!(console("SELECT COUNT(*) FROM Product LIMIT 1").is_ok(), "counting stops at a `LIMIT`");
        refused(console("SELECT name, COUNT(*) FROM Product GROUP BY category"), "`name` isn't grouped");
        refused(console("SELECT category, MAX(price) FROM Product GROUP BY category"), "`MAX` isn't kept for each group");
        refused(console("SELECT category FROM Product GROUP BY category ORDER BY name"), "`name` isn't grouped, so groups");
        refused(console("SELECT category FROM Product GROUP BY category ORDER BY MIN(price)"), "`MIN` isn't kept");
        refused(console("SELECT category FROM Product GROUP BY category, category"), "grouped twice");
        refused(console("FROM Product GROUP BY category"), "names what it gives");
        refused(console("SELECT * FROM Product GROUP BY category"), "names what it gives");
        refused(console("FROM Product ORDER BY COUNT(*)"), "needs a `GROUP BY`");
        refused(console("SELECT Order.customer, COUNT(*) FROM Order JOIN User GROUP BY Order.customer"), "can't `JOIN`");
        refused(console("SELECT SUM(Order.total) FROM Order JOIN User"), "can't `JOIN`");
        assert!(console("SELECT COUNT(*) FROM Order JOIN User WHERE User.admin").is_ok(), "joined rows are counted");
        refused(rust("SELECT customer, COUNT(*) INTO Row FROM Order GROUP BY customer"), "leave out `INTO`");
        refused(console("SELECT AVG(price) FROM Product"), "no `AVG`");
    }
}
