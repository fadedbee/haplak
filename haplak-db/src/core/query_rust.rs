//! The data console's `rust` command: a query, as the `Tx` calls it stands for, written out as
//! a Rust function to paste into an app. The calls are those `query!` makes (the same index,
//! range and order, and pages of [`EDGE_LIMIT`] rows when a filter meets a `LIMIT`), so the
//! function gives the query's rows and records its reads; a comment says where it reads more.

use super::console::literal_key;
use super::envelope::EDGE_LIMIT;
use super::fields::{Shape, TimeSource};
use haplak_db_query::{self as q, Access, CmpOp, Count, Expr, FieldKind, FieldRef, IndexOn, JoinBy, KeyRef, Literal, OrderPlan, Plan, Projection, Value};
use std::collections::BTreeMap;

/// What the generator needs to know of a model: how the planner sees it, each field's shape
/// (by its Rust name, references' keys resolved), and the key shape of each index made by a
/// function (whose key type no field gives).
#[derive(Clone, Debug)]
pub struct RustModel {
    pub info: q::ModelInfo,
    pub shapes: Vec<(String, Shape)>,
    pub function_keys: Vec<(String, Shape)>,
    /// For a view: the model it is of, and the field holding its row.
    pub view: Option<(String, String)>,
}

impl RustModel {
    fn shape(&self, field: &str) -> Option<&Shape> {
        self.shapes.iter().find(|(n, _)| n == field).map(|(_, s)| s)
    }

    fn field(&self, field: &str) -> Option<&q::FieldInfo> {
        self.info.fields.iter().find(|f| f.name == field)
    }

    fn index(&self, name: &str) -> Option<&q::IndexInfo> {
        self.info.indexes.iter().find(|i| i.name == name)
    }

    /// The model whose rows are read: a view's is the one it is of.
    fn base(&self) -> &str {
        self.view.as_ref().map_or(&self.info.name, |(of, _)| of)
    }

    /// Row `row`'s primary key: its field, or a tuple of its fields (from `Model`).
    fn key_of(&self, row: &str) -> String {
        match self.info.primary_key.as_slice() {
            [one] => format!("{row}.{one}"),
            _ => format!("{row}.primary_key()"),
        }
    }

    /// The primary key's field, if it is one field.
    fn pk(&self) -> Option<&str> {
        match self.info.primary_key.as_slice() {
            [one] => Some(one),
            _ => None,
        }
    }
}

/// A Rust type, as the generator handles its values.
#[derive(Clone, Debug, PartialEq)]
struct Ty {
    text: String,
    shape: Shape,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pass {
    /// Copied (numbers, `bool`, `char`, times): passed by value.
    Copy,
    /// A `String`: passed as `&str`.
    Str,
    /// Anything else (a `Ref`, a tuple): passed by reference.
    Borrow,
}

impl Ty {
    fn pass(&self) -> Pass {
        match self.shape {
            Shape::String => Pass::Str,
            Shape::Bool | Shape::Char | Shape::I8 | Shape::I16 | Shape::I32 | Shape::I64 | Shape::I128 | Shape::U8 | Shape::U16 | Shape::U32 | Shape::U64 | Shape::U128 | Shape::F32 | Shape::F64 | Shape::Time(_) | Shape::Date => Pass::Copy,
            _ => Pass::Borrow,
        }
    }

    /// Whether its values are copied: a `Copy` type, or a `Ref` (or tuple) of only those.
    fn copied(&self) -> bool {
        fn copied(shape: &Shape) -> bool {
            match shape {
                Shape::Id { key, .. } => copied(key),
                Shape::Tuple(parts) => parts.iter().all(copied),
                s => Ty { text: String::new(), shape: s.clone() }.pass() == Pass::Copy,
            }
        }
        copied(&self.shape)
    }

    /// As a function's parameter.
    fn param(&self) -> String {
        match self.pass() {
            Pass::Copy => self.text.clone(),
            Pass::Str => "&str".into(),
            Pass::Borrow => format!("&{}", self.text),
        }
    }
}

/// A shape's Rust type; `reference`: an `Id` in it is a checked `Ref`.
fn rust_type(shape: &Shape, reference: bool) -> String {
    match shape {
        Shape::Bool => "bool".into(),
        Shape::I8 => "i8".into(),
        Shape::I16 => "i16".into(),
        Shape::I32 => "i32".into(),
        Shape::I64 => "i64".into(),
        Shape::I128 => "i128".into(),
        Shape::U8 => "u8".into(),
        Shape::U16 => "u16".into(),
        Shape::U32 => "u32".into(),
        Shape::U64 => "u64".into(),
        Shape::U128 => "u128".into(),
        Shape::F32 => "f32".into(),
        Shape::F64 => "f64".into(),
        Shape::Char => "char".into(),
        Shape::String => "String".into(),
        Shape::Option(s) => format!("Option<{}>", rust_type(s, reference)),
        Shape::Seq(s) => format!("Vec<{}>", rust_type(s, reference)),
        Shape::Map(k, v) => format!("BTreeMap<{}, {}>", rust_type(k, reference), rust_type(v, reference)),
        Shape::Tuple(parts) => format!("({})", parts.iter().map(|p| rust_type(p, reference)).collect::<Vec<_>>().join(", ")),
        Shape::Time(TimeSource::Cluster) => "ClusterTime".into(),
        Shape::Time(TimeSource::Agreed) => "AgreedTime".into(),
        Shape::Time(TimeSource::External) => "ExternalTime".into(),
        Shape::Date => "Date".into(),
        Shape::Blob => "Blob".into(),
        Shape::Id { model, .. } if reference => format!("Ref<{model}>"),
        Shape::Id { model, .. } => format!("Id<{model}>"),
        Shape::Json => "serde_json::Value".into(),
    }
}

const KEYWORDS: [&str; 39] = [
    "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum", "extern", "false", "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub", "ref", "return", "self", "static", "struct", "super", "trait", "true", "type",
    "unsafe", "use", "where", "while", "out", "tx",
];

/// A model's row's variable: `Order` is `order`, `OrderLine` is `order_line`.
fn var(model: &str) -> String {
    let mut s = String::new();
    for (i, c) in model.chars().enumerate() {
        if c.is_uppercase() && i > 0 {
            s.push('_');
        }
        s.extend(c.to_lowercase());
    }
    if KEYWORDS.contains(&s.as_str()) { format!("{s}_row") } else { s }
}

fn is_ident(s: &str) -> bool {
    let mut cs = s.chars();
    cs.next().is_some_and(|c| c.is_alphabetic() || c == '_') && cs.all(|c| c.is_alphanumeric() || c == '_') && !KEYWORDS.contains(&s)
}

/// A value, written in Rust, with how it is passed.
#[derive(Clone, Debug)]
struct Val {
    /// As `Pass` says: by value (`5u32`, `n`), as a `&str` (`"c3"`, `code`), or a reference.
    text: String,
    pass: Pass,
    /// A reference to a value that is copied (a `Ref` whose key is a number): `*v` owns it.
    copy: bool,
}

impl Val {
    /// As `&Q`, for a key: `&5u32`, `"c3"`, `customer`.
    fn key(&self) -> String {
        match self.pass {
            Pass::Copy => format!("&{}", self.text),
            Pass::Str | Pass::Borrow => self.text.clone(),
        }
    }

    /// Owned, for a range's bound or a tuple's part.
    fn owned(&self) -> String {
        match self.pass {
            Pass::Copy => self.text.clone(),
            Pass::Str => format!("{}.to_string()", self.text),
            Pass::Borrow if self.copy => format!("*{}", self.text),
            Pass::Borrow => format!("{}.clone()", self.text),
        }
    }
}

struct Gen<'m> {
    models: &'m [RustModel],
    plan: &'m Plan,
    /// Each hole's parameter: its name and type, by the hole's number.
    params: BTreeMap<usize, (String, String)>,
    /// What the function says of its reads, where they differ from `query!`'s.
    notes: Vec<String>,
    /// The holes that are lists (`IN {list}`).
    lists: Vec<usize>,
    /// Names a hole's parameter can't have: the rows' variables, and the body's own.
    taken: Vec<String>,
    /// Whether the rows are the query's view by now, not its model's.
    viewed: bool,
}

impl<'m> Gen<'m> {
    fn model_of(&self, f: &FieldRef) -> Result<usize, String> {
        match &f.model {
            None => Ok(0),
            Some(m) => self.models.iter().position(|d| d.info.name == m.text).ok_or_else(|| format!("`{}` isn't a model of this query", m.text)),
        }
    }

    /// Field `f`'s model, and its type (the inside of an `Option`) and whether it is one.
    fn field_ty(&self, f: &FieldRef) -> Result<(usize, Ty, bool), String> {
        let m = self.model_of(f)?;
        let model = &self.models[m];
        let (Some(shape), Some(info)) = (model.shape(&f.name.text), model.field(&f.name.text)) else {
            return Err(format!("{} has no field `{}`", model.info.name, f.name.text));
        };
        let reference = matches!(info.kind, FieldKind::Reference { .. });
        let (inner, optional) = match shape {
            Shape::Option(s) => ((**s).clone(), true),
            s => (s.clone(), false),
        };
        Ok((m, Ty { text: rust_type(&inner, reference), shape: inner }, optional))
    }

    /// `row.field`, in the closure or loop the rows are in.
    fn at(&self, f: &FieldRef) -> Result<String, String> {
        let model = &self.models[self.model_of(f)?];
        Ok(format!("{}.{}", var(if self.viewed { &model.info.name } else { model.base() }), f.name.text))
    }

    /// As [`Gen::at`], to be moved out of the row: a view's model's field is its row's (a
    /// `Deref` only lends it).
    fn taken_from(&self, f: &FieldRef) -> Result<String, String> {
        let model = &self.models[self.model_of(f)?];
        Ok(match &model.view {
            Some((_, row)) if self.viewed && !model.info.is_own(&f.name.text) => format!("{}.{row}.{}", var(&model.info.name), f.name.text),
            _ => self.at(f)?,
        })
    }

    /// A value of type `ty`: a literal, or a hole's parameter.
    fn value(&mut self, v: &Value, ty: &Ty) -> Result<Val, String> {
        match v {
            // A literal is an owned value (`Some(3u32)`), but a string's, which is a `&str`.
            Value::Literal(lit, _) => literal(lit, ty).map(|text| Val { text, pass: if ty.pass() == Pass::Borrow { Pass::Copy } else { ty.pass() }, copy: false }),
            Value::Hole { index, text, .. } => Ok(Val { text: self.param(*index, text, ty.param()), pass: ty.pass(), copy: ty.copied() }),
        }
    }

    /// Hole `index`'s parameter (named as the hole's text if it is a name), of type `ty`.
    fn param(&mut self, index: usize, text: &str, ty: String) -> String {
        if let Some((name, _)) = self.params.get(&index) {
            return name.clone();
        }
        let bare = text.trim().trim_start_matches(['&', '*']).trim();
        let mut name = if is_ident(bare) { bare.to_string() } else { format!("arg{index}") };
        if self.params.values().any(|(n, _)| *n == name) || self.taken.contains(&name) {
            name = format!("{name}{index}");
        }
        self.params.insert(index, (name.clone(), ty));
        name
    }

    /// A comparison of field `f` with a value.
    fn cmp(&mut self, f: &FieldRef, op: CmpOp, v: &Value) -> Result<String, String> {
        let (_, ty, optional) = self.field_ty(f)?;
        let at = self.at(f)?;
        let v = self.value(v, &ty)?;
        let op = op.text();
        let op = if op == "=" { "==" } else { op };
        let ordering = !matches!(op, "==" | "!=");
        Ok(match (optional, v.pass) {
            (false, Pass::Copy) => format!("{at} {op} {}", v.text),
            (false, Pass::Str) if ordering => format!("{at}.as_str() {op} {}", v.text),
            (false, Pass::Str) => format!("{at} {op} {}", v.text),
            (false, Pass::Borrow) => format!("{at} {op} *{}", v.text),
            (true, Pass::Copy) => format!("{at} {op} Some({})", v.text),
            (true, Pass::Str) => format!("{at}.as_deref() {op} Some({})", v.text),
            (true, Pass::Borrow) => format!("{at}.as_ref() {op} Some({})", v.text),
        })
    }

    /// The test of a row that `e` makes.
    fn expr(&mut self, e: &Expr) -> Result<String, String> {
        Ok(match e {
            Expr::Or(a, b) => format!("({} || {})", self.expr(a)?, self.expr(b)?),
            Expr::And(a, b) => format!("{} && {}", self.expr(a)?, self.expr(b)?),
            Expr::Not(a, _) => not(&self.expr(a)?),
            Expr::Cmp { field, op, value } => self.cmp(field, *op, value)?,
            Expr::Between { field, low, high } => format!("({} && {})", self.cmp(field, CmpOp::Ge, low)?, self.cmp(field, CmpOp::Le, high)?),
            Expr::In { field, values } => {
                let each = values.iter().map(|v| self.cmp(field, CmpOp::Eq, v)).collect::<Result<Vec<_>, _>>()?;
                format!("({})", each.join(" || "))
            }
            Expr::InHole { field, hole } => {
                let (_, ty, optional) = self.field_ty(field)?;
                let at = self.at(field)?;
                let Value::Hole { index, text, .. } = hole else { return Err("IN takes a list".into()) };
                let list = self.param(*index, text, format!("&[{}]", ty.text));
                if optional { format!("{at}.as_ref().is_some_and(|v| {list}.contains(v))") } else { format!("{list}.contains(&{at})") }
            }
            Expr::Like { field, prefix, .. } => {
                let (_, _, optional) = self.field_ty(field)?;
                let at = self.at(field)?;
                if optional { format!("{at}.as_deref().is_some_and(|s| s.starts_with({prefix:?}))") } else { format!("{at}.starts_with({prefix:?})") }
            }
            Expr::IsNull { field, not } => format!("{}.{}()", self.at(field)?, if *not { "is_some" } else { "is_none" }),
            Expr::Field(field) => {
                let (_, _, optional) = self.field_ty(field)?;
                if optional { format!("{} == Some(true)", self.at(field)?) } else { self.at(field)? }
            }
        })
    }

    /// The types of key `key`'s parts, from the fields it is over.
    fn key_types(&self, key: &KeyRef) -> Result<Vec<Ty>, String> {
        let from = &self.models[0];
        let field = |name: &str| self.field_ty(&FieldRef { model: None, name: q::Name { text: name.to_string(), at: q::Span::default() } }).map(|(_, ty, opt)| (ty, opt));
        match key {
            // A key's `Ref`s are looked up by `Id`s.
            KeyRef::PrimaryKey => from
                .info
                .primary_key
                .iter()
                .map(|f| {
                    let (ty, _) = field(f)?;
                    Ok(Ty { text: rust_type(&ty.shape, false), ..ty })
                })
                .collect(),
            KeyRef::Index(name) => {
                let index = from.index(name).ok_or_else(|| format!("{} has no index {name}", from.info.name))?;
                match &index.on {
                    IndexOn::Fields(fs) => fs
                        .iter()
                        .map(|f| {
                            let (ty, opt) = field(f)?;
                            // An optional index holds the `Option`'s inside; another, the `Option`.
                            Ok(if opt && !index.optional { Ty { text: format!("Option<{}>", ty.text), shape: Shape::Option(Box::new(ty.shape)) } } else { ty })
                        })
                        .collect(),
                    IndexOn::Function => {
                        let shape = from.function_keys.iter().find(|(n, _)| n == name).map_or(Shape::Json, |(_, s)| s.clone());
                        Ok(vec![Ty { text: rust_type(&shape, false), shape }])
                    }
                }
            }
        }
    }

    /// The index's constant: `OrderIndex::customer`.
    fn index_const(&self, name: &str) -> String {
        format!("{}Index::{name}", self.models[0].base())
    }

    /// A range's bounds over one part of type `ty`, as Rust's ranges write them.
    fn bounds(&mut self, range: &q::KeyRange, ty: &Ty) -> Result<Bounds, String> {
        if let Some(prefix) = &range.prefix {
            let from = Some((format!("{prefix:?}.to_string()"), true));
            let to = q::prefix_end(prefix).map(|end| (format!("{end:?}.to_string()"), false));
            return Ok(Bounds { from, to });
        }
        let mut one = |b: &Option<(Value, bool)>| -> Result<Option<(String, bool)>, String> {
            match b {
                Some((v, incl)) => Ok(Some((self.value(v, ty)?.owned(), *incl))),
                None => Ok(None),
            }
        };
        Ok(Bounds { from: one(&range.from)?, to: one(&range.to)? })
    }

    /// Where the rows are read: the `FROM` model's source.
    fn read(&mut self) -> Result<Read, String> {
        let access = self.plan.access.clone();
        Ok(match &access {
            Access::Full | Access::InOrder { key: KeyRef::PrimaryKey, .. } => Read::Keys(Bounds::default()),
            Access::InOrder { key: KeyRef::Index(name), .. } => Read::Index { index: self.index_const(name), bounds: Bounds::default(), next: Some(0) },
            Access::Range { key: KeyRef::PrimaryKey, range } if self.models[0].pk().is_none() => self.read_part_of_key(range)?,
            Access::Range { key: KeyRef::PrimaryKey, range } => {
                let ty = self.key_types(&KeyRef::PrimaryKey)?.remove(0);
                match range.eq.first() {
                    Some(v) => Read::Get(self.value(v, &ty)?.key()),
                    None => Read::Keys(self.bounds(range, &ty)?),
                }
            }
            Access::Lookups { key: KeyRef::PrimaryKey, .. } if self.models[0].pk().is_none() => {
                return Err(format!("rust can't write look-ups of several of {}'s keys, which are of several fields: query! reads them as `{}`", self.models[0].info.name, q::explain(self.plan)));
            }
            Access::Range { key: key @ KeyRef::Index(name), range } => {
                let types = self.key_types(key)?;
                let n = types.len();
                let eq = range.eq.iter().zip(&types).map(|(v, ty)| self.value(v, ty)).collect::<Result<Vec<_>, _>>()?;
                let index = self.index_const(name);
                if eq.len() == n {
                    let key = if n == 1 { eq[0].key() } else { format!("&({})", eq.iter().map(Val::owned).collect::<Vec<_>>().join(", ")) };
                    Read::Whole { index, key }
                } else {
                    let narrowed = eq.iter().fold(index, |i, v| format!("{i}.starting({})", v.key()));
                    let part = eq.len();
                    let bounds = self.bounds(range, &types[part])?;
                    if part + 1 < n && !bounds.is_all() {
                        // `query!` reads only the keys whose next part is in the range; these
                        // calls read every key under the parts before it, and test the rest.
                        let on = self.models[0].index(name).map_or(IndexOn::Function, |i| i.on.clone());
                        let IndexOn::Fields(fs) = &on else { return Err(format!("index {name} has no fields")) };
                        let f = FieldRef { model: None, name: q::Name { text: fs[part].clone(), at: q::Span::default() } };
                        let test = self.bound_test(&f, range)?;
                        self.notes.push(format!("// This reads every key of {name} under its first {part} part(s), and tests {} itself.", fs[part]));
                        Read::Index { index: narrowed, bounds: Bounds::default(), next: Some(part) }.tested(test)
                    } else {
                        Read::Index { index: narrowed, bounds, next: Some(part) }
                    }
                }
            }
            Access::Lookups { key, eq, values } => {
                let types = self.key_types(key)?;
                let part = eq.len();
                let eq = eq.iter().zip(&types).map(|(v, ty)| self.value(v, ty)).collect::<Result<Vec<_>, _>>()?;
                let ty = types[part].clone();
                let whole = part + 1 == types.len();
                let mut literals = Vec::new();
                let mut lists = Vec::new();
                let mut holes = Vec::new();
                for v in values {
                    match v {
                        Value::Literal(lit, _) => {
                            let bytes = literal_key(&ty.shape, lit)?;
                            literals.push((bytes, self.value(v, &ty)?));
                        }
                        Value::Hole { index, text, .. } if self.is_list(*index) => lists.push(self.param(*index, text, format!("&[{}]", ty.text))),
                        Value::Hole { .. } => holes.push(self.value(v, &ty)?),
                    }
                }
                // One look-up for each distinct key, in the keys' order.
                literals.sort_by(|a, b| a.0.cmp(&b.0));
                literals.dedup_by(|a, b| a.0 == b.0);
                let keys = if lists.is_empty() && holes.is_empty() {
                    Keys::Literal(literals.into_iter().map(|(_, v)| v).collect())
                } else {
                    let mut owned: Vec<String> = literals.iter().map(|(_, v)| v.owned()).collect();
                    owned.extend(holes.iter().map(Val::owned));
                    Keys::Sorted { ty: ty.text.clone(), owned, lists }
                };
                let narrowed = match key {
                    KeyRef::PrimaryKey => None,
                    KeyRef::Index(name) => Some(eq.iter().fold(self.index_const(name), |i, v| format!("{i}.starting({})", v.key()))),
                };
                Read::Lookups { narrowed, whole, keys, pass: ty.pass() }
            }
        })
    }

    /// A read of a key of several fields: a `get` of a whole one, or, given its first field
    /// alone, that field's index, which holds the same rows in the same order.
    fn read_part_of_key(&mut self, range: &q::KeyRange) -> Result<Read, String> {
        let from = &self.models[0];
        let types = self.key_types(&KeyRef::PrimaryKey)?;
        if range.eq.len() == types.len() {
            let eq = range.eq.iter().zip(&types).map(|(v, ty)| self.value(v, ty)).collect::<Result<Vec<_>, _>>()?;
            return Ok(Read::Get(format!("&({})", eq.iter().map(Val::owned).collect::<Vec<_>>().join(", "))));
        }
        let first = &from.info.primary_key[..1];
        let index = from.info.indexes.iter().find(|i| i.on == IndexOn::Fields(first.to_vec())).map(|i| i.name.clone());
        let (Some(index), [v], None, None, None) = (index, range.eq.as_slice(), &range.from, &range.to, &range.prefix) else {
            return Err(format!("rust can't write this range of {}'s key, which is of several fields: query! reads it as `{}`", from.info.name, q::explain(self.plan)));
        };
        self.notes.push(format!("// This finds the rows by index {index}: query! reads their range of the primary key."));
        let ty = self.key_types(&KeyRef::Index(index.clone()))?.remove(0);
        Ok(Read::Whole { index: self.index_const(&index), key: self.value(v, &ty)?.key() })
    }

    fn is_list(&self, index: usize) -> bool {
        self.lists.contains(&index)
    }

    /// The test that field `f` is in `range` (its bounds only).
    fn bound_test(&mut self, f: &FieldRef, range: &q::KeyRange) -> Result<String, String> {
        let mut tests = Vec::new();
        if let Some(prefix) = &range.prefix {
            tests.push(self.expr(&Expr::Like { field: f.clone(), prefix: prefix.clone(), at: q::Span::default() })?);
        }
        if let Some((v, incl)) = &range.from {
            tests.push(self.cmp(f, if *incl { CmpOp::Ge } else { CmpOp::Gt }, v)?);
        }
        if let Some((v, incl)) = &range.to {
            tests.push(self.cmp(f, if *incl { CmpOp::Le } else { CmpOp::Lt }, v)?);
        }
        Ok(tests.join(" && "))
    }

    /// The key a row of the `FROM` model has in what `Read::Index` reads, after its first
    /// `part` parts: for `.after` and `.before`.
    fn rest_of_key(&self, index: &str, part: usize, row: &str) -> Option<String> {
        let name = index.rsplit("::").next()?.split('.').next()?;
        let index = self.models[0].index(name)?;
        let IndexOn::Fields(fs) = &index.on else { return None };
        let optional = |f: &str| index.optional && self.models[0].field(f).is_some_and(|i| i.optional);
        // A row an optional index holds has its `Some`.
        let rest: Vec<String> = fs[part..].iter().map(|f| if optional(f) { format!("{row}.{f}.as_ref().expect(\"an optional index holds only Some\")") } else { format!("{row}.{f}") }).collect();
        Some(match rest.as_slice() {
            [one] if one.ends_with(')') => one.clone(),
            [one] => format!("&{one}"),
            many => format!("&({})", many.iter().map(|r| format!("{r}.clone()")).collect::<Vec<_>>().join(", ")),
        })
    }
}

/// Whether a test is one term, which `!` may stand before: `p.shelf.is_none()`.
fn atomic(s: &str) -> bool {
    let mut depth = 0i32;
    for c in s.chars() {
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            ' ' if depth == 0 => return false,
            _ => {}
        }
    }
    true
}

/// `s` without the brackets around the whole of it, if it has them: `(a || b)` is `a || b`.
fn unbracketed(s: &str) -> &str {
    let Some(inner) = s.strip_prefix('(').and_then(|r| r.strip_suffix(')')) else { return s };
    let mut depth = 0i32;
    for c in inner.chars() {
        match c {
            '(' => depth += 1,
            ')' if depth == 0 => return s,
            ')' => depth -= 1,
            _ => {}
        }
    }
    inner
}

/// The opposite test: `!x`, `x` for `!x`, or `!(x op y)`.
fn not(s: &str) -> String {
    match s.strip_prefix('!') {
        Some(rest) if atomic(rest) => unbracketed(rest).to_string(),
        _ if atomic(s) => format!("!{s}"),
        _ => format!("!({})", unbracketed(s)),
    }
}

/// A literal of type `ty`, in Rust.
fn literal(lit: &Literal, ty: &Ty) -> Result<String, String> {
    let suffix = |n: &str| format!("{n}{}", ty.text);
    Ok(match (&ty.shape, lit) {
        (Shape::Option(inner), lit) => {
            let inner = Ty { text: ty.text.strip_prefix("Option<").and_then(|t| t.strip_suffix('>')).unwrap_or(&ty.text).to_string(), shape: (**inner).clone() };
            let text = literal(lit, &inner)?;
            format!("Some({})", if inner.pass() == Pass::Str { format!("{text}.to_string()") } else { text })
        }
        (Shape::I8 | Shape::I16 | Shape::I32 | Shape::I64 | Shape::I128 | Shape::U8 | Shape::U16 | Shape::U32 | Shape::U64 | Shape::U128, Literal::Number(n)) if !n.contains('.') => suffix(n),
        (Shape::F32 | Shape::F64, Literal::Number(n)) => suffix(&if n.contains('.') { n.clone() } else { format!("{n}.0") }),
        (Shape::Bool, Literal::Bool(b)) => b.to_string(),
        (Shape::String, Literal::Str(s)) => format!("{s:?}"),
        (Shape::Char, Literal::Str(s)) if s.chars().count() == 1 => format!("{:?}", s.chars().next().unwrap_or_default()),
        (shape, lit) => {
            let lit = super::console::literal_text(lit);
            return Err(match shape {
                Shape::Id { model, .. } => format!("{lit} is a key, and query! compares a Ref with a Ref: use a hole, such as {{Ref::of(&{})}}", var(model)),
                _ => format!("rust can't write {lit} as a {}: use a hole, such as {{value}}", ty.text),
            });
        }
    })
}

/// A range's bounds, each written as an owned value, and whether it is included.
#[derive(Clone, Debug, Default)]
struct Bounds {
    from: Option<(String, bool)>,
    to: Option<(String, bool)>,
}

impl Bounds {
    fn is_all(&self) -> bool {
        self.from.is_none() && self.to.is_none()
    }

    /// As Rust writes the range: `2..5`, `..=5`, `..`, or a pair of `Bound`s.
    fn text(&self) -> String {
        match (&self.from, &self.to) {
            (None, None) => "..".into(),
            (Some((a, true)), None) => format!("{a}.."),
            (None, Some((b, false))) => format!("..{b}"),
            (None, Some((b, true))) => format!("..={b}"),
            (Some((a, true)), Some((b, false))) => format!("{a}..{b}"),
            (Some((a, true)), Some((b, true))) => format!("{a}..={b}"),
            (from, to) => format!("({}, {})", bound(from), bound(to)),
        }
    }

    /// After (or, `desc`, before) primary key `pk`.
    fn past(&self, pk: String, desc: bool) -> Bounds {
        let b = Some((pk, false));
        if desc { Bounds { from: self.from.clone(), to: b } } else { Bounds { from: b, to: self.to.clone() } }
    }
}

fn bound(b: &Option<(String, bool)>) -> String {
    match b {
        Some((v, true)) => format!("Bound::Included({v})"),
        Some((v, false)) => format!("Bound::Excluded({v})"),
        None => "Bound::Unbounded".into(),
    }
}

#[derive(Clone, Debug)]
enum Keys {
    /// Known now: in the order of their keys, each once.
    Literal(Vec<Val>),
    /// Some from holes: sorted and made distinct when the function runs.
    Sorted { ty: String, owned: Vec<String>, lists: Vec<String> },
}

#[derive(Clone, Debug)]
enum Read {
    /// One row, by primary key.
    Get(String),
    /// A range of primary keys.
    Keys(Bounds),
    /// One whole key of an index.
    Whole { index: String, key: String },
    /// A range of an index (narrowed by `starting`): `next` is the part the range is over.
    Index { index: String, bounds: Bounds, next: Option<usize> },
    /// As `inner`, with each row tested too.
    Tested(Box<Read>, String),
    /// A look-up of each key, by primary key, or by an index narrowed to the parts before it.
    Lookups { narrowed: Option<String>, whole: bool, keys: Keys, pass: Pass },
}

impl Read {
    fn tested(self, test: String) -> Read {
        Read::Tested(Box::new(self), test)
    }
}

/// A body's lines, indented.
struct Body {
    lines: Vec<String>,
    depth: usize,
    /// The `if` just opened, with nothing in it yet: where its first line is, and its
    /// conditions, so that an `if` directly in it joins them (`if let .. && let ..`).
    chain: Option<(usize, Vec<String>)>,
}

impl Body {
    fn line(&mut self, s: impl AsRef<str>) {
        self.chain = None;
        self.lines.push(format!("{}{}", "    ".repeat(self.depth), s.as_ref()));
    }

    /// Opens `if cond {`, or adds `cond` to the `if` just opened: whether it opened a block
    /// (which is then for the caller to close).
    fn open_if(&mut self, cond: impl AsRef<str>) -> bool {
        let cond = cond.as_ref().to_string();
        match self.chain.take() {
            Some((at, mut conds)) => {
                conds.push(cond);
                self.lines.truncate(at);
                let indent = "    ".repeat(self.depth - 1);
                self.lines.push(format!("{indent}if {}", conds[0]));
                for c in &conds[1..] {
                    self.lines.push(format!("{indent}    && {c}"));
                }
                self.lines.push(format!("{indent}{{"));
                self.chain = Some((at, conds));
                false
            }
            None => {
                let at = self.lines.len();
                // Alone, its brackets go; in a chain, `a || b` keeps them.
                self.open(format!("if {} {{", unbracketed(&cond)));
                self.chain = Some((at, vec![cond]));
                true
            }
        }
    }

    fn open(&mut self, s: impl AsRef<str>) {
        self.line(s);
        self.depth += 1;
    }

    fn close(&mut self, s: &str) {
        self.depth -= 1;
        self.line(s);
    }
}

/// The function that does query `query` (planned as `plan`; `models`, those it names, in the
/// order it names them, the `FROM` model first), as Rust to paste into an app.
/// `note`: what to say of how it reads, as `query!` warns of a query that reads every row.
pub fn rust(text: &str, query: &q::Query, plan: &Plan, models: &[RustModel], note: Option<&str>, krate: &str) -> Result<String, String> {
    if let (Some(q::Aggregate::Count), Some((of, _))) = (&plan.aggregate, &models[0].view)
        && !plan.filter.as_ref().is_some_and(|e| e.fields().iter().any(|f| models[0].info.is_own(&f.name.text)))
    {
        // Counted from its model's rows: no total is read.
        let mut model = models[0].clone();
        model.view = None;
        model.info.name = of.clone();
        return rust(text, query, plan, &[model], note, krate);
    }
    if plan.aggregate.is_some() {
        return aggregate(text, query, plan, models, note, krate);
    }
    let mut lists = Vec::new();
    if let Some((_, e)) = &query.filter {
        list_holes(e, &mut lists);
    }
    let mut taken: Vec<String> = models.iter().flat_map(|d| [var(&d.info.name), var(d.base())]).collect();
    taken.extend(["k", "keys", "last", "page", "more", "a", "b", "v", "s"].map(String::from));
    taken.extend(models.iter().flat_map(|d| d.info.fields.iter().filter(|f| f.optional).map(move |f| format!("{}_{}", var(&d.info.name), f.name))));
    let mut g = Gen { models, plan, params: BTreeMap::new(), notes: Vec::new(), lists, taken, viewed: false };
    let from = &models[0];
    let m = from.base().to_string();
    let row = var(&m);
    let view = from.view.is_some().then(|| from.info.name.clone());
    let desc = plan.order == OrderPlan::Reversed;
    let sorted = match &plan.order {
        OrderPlan::Sorted(items) => Some(items.clone()),
        _ => None,
    };
    let limit = match &plan.limit {
        Some(Count::Number(n, _)) => Some(n.to_string()),
        Some(Count::Hole { index, text, .. }) => Some(g.param(*index, text, "usize".into())),
        None => None,
    };
    let (own, others): (Vec<&Expr>, Vec<&Expr>) = match &plan.filter {
        Some(e) => e.and_terms().into_iter().partition(|t| t.fields().iter().all(|f| g.model_of(f) == Ok(0) && !from.info.is_own(&f.name.text))),
        None => (Vec::new(), Vec::new()),
    };
    let read = g.read()?;
    let (read, read_test) = match read {
        Read::Tested(inner, test) => (*inner, Some(test)),
        r => (r, None),
    };
    let mut own: Vec<String> = own.iter().map(|t| g.expr(t)).collect::<Result<_, _>>()?;
    own.extend(read_test);
    g.viewed = view.is_some();
    let others: Vec<String> = others.iter().map(|t| g.expr(t)).collect::<Result<_, _>>()?;
    let joined = !plan.joins.is_empty();
    // As `query!`: a row read may give other than one row, so pages are read until enough pass.
    let uneven = !own.is_empty() || !others.is_empty() || joined;
    let streamed = limit.is_some() && sorted.is_none();

    // The row's type, and each row pushed.
    let vars: Vec<String> = models.iter().map(|d| var(&d.info.name)).collect();
    let row_type = if joined { format!("({})", models.iter().map(|d| d.info.name.clone()).collect::<Vec<_>>().join(", ")) } else { from.info.name.clone() };

    let mut b = Body { lines: Vec::new(), depth: 1, chain: None };
    let first = |desc: bool| if desc { "last" } else { "first" };

    // Each row read, filtered and joined, into `out`; `stop`: once `out` has enough.
    // `in_loop`: the row is a loop's, so a row that fails the filter is skipped by `continue`.
    let each = |g: &mut Gen<'_>, b: &mut Body, stop: Option<&str>, in_loop: bool| -> Result<(), String> {
        let mut opened = 0;
        if !own.is_empty() && in_loop {
            b.open(format!("if {} {{", not(&own.join(" && "))));
            b.line("continue;");
            b.close("}");
        } else if !own.is_empty() && b.open_if(own.join(" && ")) {
            opened += 1;
        }
        if let Some(view) = &view {
            b.line(format!("let {} = tx.view::<{view}>({row})?;", var(view)));
        }
        for (j, join) in plan.joins.iter().enumerate() {
            let target = &models[j + 1];
            let s = g.model_of(&join.from)?;
            let source = &models[s];
            let (_, _, optional) = g.field_ty(&join.from)?;
            let at = g.at(&join.from)?;
            let info = source.field(&join.from.name.text).cloned();
            let is_ref_to = |info: &Option<q::FieldInfo>, name: &str| matches!(info, Some(q::FieldInfo { kind: FieldKind::Reference { target } | FieldKind::Id { target }, .. }) if target == name);
            let is_id = |info: &Option<q::FieldInfo>| matches!(info, Some(q::FieldInfo { kind: FieldKind::Id { .. }, .. }));
            let tvar = &vars[j + 1];
            // The field (or the `Option`'s inside), and a reference to it.
            let (field, value) = if optional {
                let some = format!("{}_{}", vars[s], join.from.name.text);
                if b.open_if(format!("let Some({some}) = &{at}")) {
                    opened += 1;
                }
                (some.clone(), some)
            } else {
                (at.clone(), format!("&{at}"))
            };
            let found = match &join.by {
                JoinBy::Get if is_ref_to(&info, &target.info.name) => format!("tx.get::<{}, _>({field}.key())?", target.info.name),
                // Its key is a `Ref` to this row.
                JoinBy::Get if is_ref_to(&target.field(&join.to.name.text).cloned(), &source.info.name) && source.pk() == Some(join.from.name.text.as_str()) => format!("tx.get::<{}, _>(&Id::of(&{}))?", target.info.name, vars[s]),
                JoinBy::Get => format!("tx.get::<{}, _>({value})?", target.info.name),
                JoinBy::AllBy(index) => {
                    let to = target.field(&join.to.name.text).cloned();
                    let by_pk = source.info.primary_key == [join.from.name.text.clone()];
                    let made = if is_id(&to) { "Id" } else { "Ref" };
                    let key = if is_ref_to(&to, &source.info.name) && by_pk { format!("&{made}::of(&{})", vars[s]) } else { value.clone() };
                    format!("tx.all_by({}Index::{index}, {key})?", target.info.name)
                }
            };
            // A row by primary key is there or not; by an index, there may be many.
            if join.by != JoinBy::Get {
                b.open(format!("for {tvar} in {found} {{"));
                opened += 1;
            } else if b.open_if(format!("let Some({tvar}) = {found}")) {
                opened += 1;
            }
        }
        let pushed = if joined {
            let last = vars.len() - 1;
            format!("({})", vars.iter().enumerate().map(|(k, v)| if k == last { v.clone() } else { format!("{v}.clone()") }).collect::<Vec<_>>().join(", "))
        } else {
            vars[0].clone()
        };
        if others.is_empty() {
            b.line(format!("out.push({pushed});"));
        } else if stop.is_none() {
            // Alone in its block, so it may join the `if` it is in.
            if b.open_if(others.join(" && ")) {
                opened += 1;
            }
            b.line(format!("out.push({pushed});"));
        } else {
            b.open(format!("if {} {{", unbracketed(&others.join(" && "))));
            b.line(format!("out.push({pushed});"));
            b.close("}");
        }
        if let Some(n) = stop {
            b.open(format!("if out.len() >= {n} {{"));
            b.line("break 'read;");
            b.close("}");
        }
        for _ in 0..opened {
            b.close("}");
        }
        Ok(())
    };

    let new_out = format!("let mut out: Vec<{row_type}> = Vec::new();");
    // Sorted or cut after reading.
    let cut = sorted.is_some();
    let kept = |all: String, b: &mut Body| {
        let mt = if cut || limit.is_some() { "mut " } else { "" };
        if let Some(view) = &view {
            b.line(format!("let rows: Vec<{m}> = {all};"));
            b.line(format!("let {mt}out = tx.views::<{view}>(rows)?;"));
            return;
        }
        let m = mt;
        b.line(format!("let {m}out: Vec<{row_type}> = {all};"));
    };
    // Whether the read gives exactly the rows wanted, so nothing is left to cut.
    let mut exact = false;
    // A page of exactly the rows wanted.
    let page = |call: String, b: &mut Body| match &view {
        Some(view) => {
            b.line(format!("let rows = {call};"));
            b.line(format!("let out = tx.views::<{view}>(rows)?;"));
        }
        None => b.line(format!("let out = {call};")),
    };
    match (&read, streamed, uneven) {
        // No filter or join: a page of exactly the rows wanted.
        (Read::Keys(bounds), true, false) => {
            let n = limit.clone().unwrap_or_default();
            page(format!("tx.{}_n::<{m}>({}, {n})?", first(desc), bounds.text()), &mut b);
            exact = true;
        }
        (Read::Index { index, bounds, .. }, true, false) => {
            let n = limit.clone().unwrap_or_default();
            page(format!("tx.{}_n_by({index}, {}, {n})?", first(desc), bounds.text()), &mut b);
            exact = true;
        }
        (Read::Whole { index, key }, true, false) => {
            let n = limit.clone().unwrap_or_default();
            page(format!("tx.{}_n_by({}, .., {n})?", first(desc), only(index, key)), &mut b);
            exact = true;
        }
        // A filter or a join with a limit: pages of rows, until enough pass.
        (Read::Keys(_) | Read::Index { .. } | Read::Whole { .. }, true, true) if pageable(&g, &read) => {
            let n = limit.clone().unwrap_or_default();
            let (call, after) = paged_calls(&g, &read, &m, &row, desc);
            b.line(&new_out);
            b.line(format!("let mut last: Option<{m}> = None;"));
            b.open("'read: loop {");
            b.open("let page = match &last {");
            b.line(format!("None => {call},"));
            b.line(format!("Some({row}) => {after},"));
            b.close("};");
            b.line(format!("let more = page.len() == {EDGE_LIMIT};"));
            b.line("last = page.last().cloned();");
            b.open(format!("for {row} in page {{"));
            each(&mut g, &mut b, Some(&n), true)?;
            b.close("}");
            b.open("if !more {");
            b.line("break;");
            b.close("}");
            b.close("}");
            exact = true;
        }
        (Read::Get(key), _, false) => kept(format!("tx.get::<{m}, _>({key})?.into_iter().collect()"), &mut b),
        (Read::Get(key), _, _) => {
            b.line(&new_out);
            b.open_if(format!("let Some({row}) = tx.get::<{m}, _>({key})?"));
            each(&mut g, &mut b, None, false)?;
            b.close("}");
        }
        (Read::Lookups { narrowed, whole, keys, pass }, _, _) => {
            let stop = if streamed { limit.clone() } else { None };
            if stop.is_some() && narrowed.is_some() {
                g.notes.push("// This reads each key's rows whole: query! reads them a page at a time, and stops once it has enough.".into());
            }
            b.line(&new_out);
            let (list, k) = match keys {
                Keys::Literal(vals) => {
                    let list = format!("[{}]", vals.iter().map(|v| v.text.clone()).collect::<Vec<_>>().join(", "));
                    (if desc { format!("{list}.into_iter().rev()") } else { list }, Val { text: "k".into(), pass: *pass, copy: false })
                }
                Keys::Sorted { ty, owned, lists } => {
                    match (owned.as_slice(), lists.as_slice()) {
                        ([], [list, rest @ ..]) => {
                            b.line(format!("let mut keys: Vec<{ty}> = {list}.to_vec();"));
                            for l in rest {
                                b.line(format!("keys.extend_from_slice({l});"));
                            }
                        }
                        _ => {
                            b.line(format!("let mut keys: Vec<{ty}> = vec![{}];", owned.join(", ")));
                            for l in lists {
                                b.line(format!("keys.extend_from_slice({l});"));
                            }
                        }
                    }
                    b.line("keys.sort();");
                    b.line("keys.dedup();");
                    (if desc { "keys.iter().rev()".to_string() } else { "&keys".to_string() }, Val { text: "k".into(), pass: Pass::Borrow, copy: false })
                }
            };
            let label = if stop.is_some() { "'read: " } else { "" };
            b.open(format!("{label}for k in {list} {{"));
            let rev = if desc { ".into_iter().rev()" } else { "" };
            match narrowed {
                None => {
                    b.open_if(format!("let Some({row}) = tx.get::<{m}, _>({})?", k.key()));
                }
                Some(index) if *whole => b.open(format!("for {row} in tx.all_by({index}, {})?{rev} {{", k.key())),
                Some(index) => b.open(format!("for {row} in tx.range_by({index}.starting({}), ..)?{rev} {{", k.key())),
            }
            each(&mut g, &mut b, stop.as_deref(), true)?;
            b.close("}");
            b.close("}");
        }
        (read, _, _) => {
            if streamed {
                g.notes.push("// This reads every row it may give, then keeps the first: query! stops once it has enough.".into());
            }
            let all = match read {
                Read::Keys(bounds) if bounds.is_all() => format!("tx.all::<{m}>()?"),
                Read::Keys(bounds) => format!("tx.range::<{m}>({})?", bounds.text()),
                Read::Whole { index, key } => format!("tx.all_by({index}, {key})?"),
                Read::Index { index, bounds, .. } => format!("tx.range_by({index}, {})?", bounds.text()),
                Read::Get(_) | Read::Lookups { .. } | Read::Tested(..) => return Err("this read is written above".into()),
            };
            if !uneven {
                kept(if desc { format!("{all}.into_iter().rev().collect()") } else { all }, &mut b);
            } else {
                let all = if desc { format!("{all}.into_iter().rev()") } else { all };
                b.line(&new_out);
                b.open(format!("for {row} in {all} {{"));
                each(&mut g, &mut b, None, true)?;
                b.close("}");
            }
        }
    }
    if let Some(items) = &sorted {
        // By each item, then by the rows' primary keys, as `query!` sorts.
        let (a, bb) = ("a", "b");
        let field = |r: &str, f: &FieldRef| -> Result<String, String> {
            let m = g.model_of(f)?;
            Ok(if joined { format!("{r}.{m}.{}", f.name.text) } else { format!("{r}.{}", f.name.text) })
        };
        let mut cmps = Vec::new();
        for item in items {
            let (x, y) = (field(a, &item.field)?, field(bb, &item.field)?);
            let (x, y) = if item.desc { (y, x) } else { (x, y) };
            let (_, ty, _) = g.field_ty(&item.field)?;
            cmps.push(if matches!(ty.shape, Shape::F32 | Shape::F64) { format!("{x}.partial_cmp(&{y}).unwrap_or(Ordering::Equal)") } else { format!("{x}.cmp(&{y})") });
        }
        let pks: Vec<(String, String)> = models
            .iter()
            .enumerate()
            .map(|(k, d)| if joined { (d.key_of(&format!("{a}.{k}")), d.key_of(&format!("{bb}.{k}"))) } else { (d.key_of(a), d.key_of(bb)) })
            .collect();
        // Not needed once the primary key is sorted by.
        let by_pk = !joined && items.iter().any(|i| Some(i.field.name.text.as_str()) == from.pk());
        let tie = if pks.len() == 1 {
            format!("{}.cmp(&{})", pks[0].0, pks[0].1)
        } else {
            format!("({}).cmp(&({}))", pks.iter().map(|p| format!("&{}", p.0)).collect::<Vec<_>>().join(", "), pks.iter().map(|p| format!("&{}", p.1)).collect::<Vec<_>>().join(", "))
        };
        let mut cmp = cmps.remove(0);
        for c in cmps {
            cmp = format!("{cmp}.then_with(|| {c})");
        }
        if by_pk {
            b.line(format!("out.sort_by(|{a}, {bb}| {cmp});"));
        } else {
            b.line(format!("out.sort_by(|{a}, {bb}| {cmp}.then_with(|| {tie}));"));
        }
    }
    if let Some(n) = &limit
        && !exact
    {
        b.line(format!("out.truncate({n});"));
    }
    // What the rows are made into.
    let (ret, made) = match &query.projection {
        Projection::Fields(fs) => {
            let mut types = Vec::new();
            let mut values = Vec::new();
            for f in fs {
                let (_, ty, optional) = g.field_ty(f)?;
                types.push(if optional { format!("Option<{}>", ty.text) } else { ty.text });
                values.push((f.name.text.clone(), g.taken_from(f)?));
            }
            let pattern = if joined { format!("({})", vars.join(", ")) } else { vars[0].clone() };
            match (&query.into, values.as_slice()) {
                (Some(into), _) => {
                    let into = into.text();
                    let fields: Vec<String> = values.iter().map(|(n, v)| format!("{n}: {v}")).collect();
                    (format!("Vec<{into}>"), Some(format!("|{pattern}| {into} {{ {} }}", fields.join(", "))))
                }
                (None, [(_, one)]) => (format!("Vec<{}>", types[0]), Some(format!("|{pattern}| {one}"))),
                (None, _) => (format!("Vec<({})>", types.join(", ")), Some(format!("|{pattern}| ({})", values.iter().map(|(_, v)| v.clone()).collect::<Vec<_>>().join(", ")))),
            }
        }
        _ => (format!("Vec<{row_type}>"), None),
    };
    match made {
        Some(f) => b.line(format!("Ok(out.into_iter().map({f}).collect())")),
        None => b.line("Ok(out)"),
    }

    let mut params = vec!["tx: &mut Tx<'_>".to_string()];
    params.extend(g.params.values().map(|(n, t)| format!("{n}: {t}")));
    let body = b.lines.join("\n");
    // The `'read` label is there only for a loop that can stop early.
    let body = if body.contains("break 'read") { body } else { body.replace("'read: ", "") };
    let mut uses = vec!["Error"];
    if body.contains("Id::") || g.params.values().any(|(_, t)| t.contains("Id<")) {
        uses.push("Id");
    }
    if body.contains("Ref::") || g.params.values().any(|(_, t)| t.contains("Ref<")) {
        uses.push("Ref");
    }
    if body.contains(".primary_key()") {
        uses.push("Model");
    }
    uses.sort_unstable();
    uses.push("Tx");
    let mut out = format!("use {krate}::{{{}}};\n", uses.join(", "));
    if body.contains("Bound::") {
        out += "use std::ops::Bound;\n";
    }
    if body.contains("Ordering::") {
        out += "use std::cmp::Ordering;\n";
    }
    out += "\n";
    if let Some(note) = note {
        out += &format!("// Note: {}\n", note.trim_end_matches('.'));
    }
    out += &format!("/// {}\n", text.split_whitespace().collect::<Vec<_>>().join(" "));
    out += &format!("/// Reads: {}.\n", q::explain(plan));
    for note in &g.notes {
        out += note;
        out += "\n";
    }
    out += &format!("pub fn query({}) -> Result<{ret}, Error> {{\n{body}\n}}\n", params.join(", "));
    Ok(out)
}

/// A sum's total type, from the type of what it adds up: the next wider of the same signedness.
fn total_type(shape: &Shape) -> String {
    match shape {
        Shape::Option(s) => total_type(s),
        Shape::U8 => "u16".into(),
        Shape::U16 => "u32".into(),
        Shape::U32 => "u64".into(),
        Shape::U64 | Shape::U128 => "u128".into(),
        Shape::I8 => "i16".into(),
        Shape::I16 => "i32".into(),
        Shape::I32 => "i64".into(),
        _ => "i128".into(),
    }
}

/// The function for a query that adds up: `groups_by` and `sums_by`, merged, for groups; or the
/// one call (or rows, counted) for one value.
fn aggregate(text: &str, query: &q::Query, plan: &Plan, models: &[RustModel], note: Option<&str>, krate: &str) -> Result<String, String> {
    let from = &models[0];
    let m = from.base().to_string();
    // `COUNT(*)` that no kept number gives: the rows, counted.
    if plan.aggregate == Some(q::Aggregate::Count) && !plan.counted_by_key() {
        let rows = q::Query { projection: Projection::All, ..query.clone() };
        let f = rust(text, &rows, &Plan { aggregate: None, ..plan.clone() }, models, note, krate)?;
        // `-> Result<Vec<Row>, Error> {` becomes `-> Result<usize, Error> {`, whatever `Row` is.
        let f = match (f.find("pub fn query("), f.rfind(", Error> {\n")) {
            (Some(at), Some(end)) if f[at..end].contains("-> Result<") => {
                let start = at + f[at..end].find("-> Result<").unwrap_or(0) + "-> Result<".len();
                format!("{}usize{}", &f[..start], &f[end..])
            }
            _ => return Err("rust couldn't count this query's rows".into()),
        };
        let f = match f.rfind("    Ok(out)\n}") {
            Some(at) => format!("{}    Ok(out.len())\n}}\n", &f[..at]),
            None => return Err("rust couldn't count this query's rows".into()),
        };
        return Ok(f);
    }
    let mut lists = Vec::new();
    if let Some((_, e)) = &query.filter {
        list_holes(e, &mut lists);
    }
    let taken = ["k", "keys", "groups", "totals", "out", "last", "a", "b", "t", "v", "total"].map(String::from).to_vec();
    let mut g = Gen { models, plan, params: BTreeMap::new(), notes: Vec::new(), lists, taken, viewed: false };
    let mut b = Body { lines: Vec::new(), depth: 1, chain: None };
    let limit = match &plan.limit {
        Some(Count::Number(n, _)) => Some(n.to_string()),
        Some(Count::Hole { index, text, .. }) => Some(g.param(*index, text, "usize".into())),
        None => None,
    };
    let sum_const = |name: &str| format!("{m}Sum::{name}");
    let sum_type = |name: &str| -> String {
        let field = from.info.sums.iter().find(|s| s.name == name).and_then(|s| s.field.clone()).unwrap_or_default();
        from.shape(&field).map_or("i128".into(), total_type)
    };
    // The ranges of an index's whole keys the plan reads: one, or one for each key of an `IN`.
    enum Ranges {
        /// One range; for a whole key, that key too, as `&Q`.
        One(Bounds, Option<String>),
        /// One for each key of an `IN`: `copied`, whether a key is copied, not cloned.
        Each { keys: Vec<String>, lists: Vec<String>, ty: String, copied: bool },
    }
    let ranges = |g: &mut Gen<'_>, index: &str| -> Result<(Ranges, String, Vec<Ty>), String> {
        let key = KeyRef::Index(index.to_string());
        let types = g.key_types(&key)?;
        let n = types.len();
        let key_ty = if n == 1 { types[0].text.clone() } else { format!("({})", types.iter().map(|t| t.text.clone()).collect::<Vec<_>>().join(", ")) };
        let unwritable = || format!("rust writes groups_by and sums_by over a range of index {index}'s whole key, which this `WHERE` doesn't give: query! reads it as `{}`", q::explain(plan));
        let r = match &plan.access {
            Access::Range { range, .. } if range.eq.len() == n => {
                let eq = range.eq.iter().zip(&types).map(|(v, ty)| g.value(v, ty)).collect::<Result<Vec<_>, _>>()?;
                let k = if n == 1 { eq[0].owned() } else { format!("({})", eq.iter().map(Val::owned).collect::<Vec<_>>().join(", ")) };
                let whole = if n == 1 { eq[0].key() } else { format!("&{k}") };
                Ranges::One(Bounds { from: Some((k.clone(), true)), to: Some((k, true)) }, Some(whole))
            }
            Access::Range { range, .. } if range.eq.is_empty() && (n == 1 || range.is_all()) => Ranges::One(g.bounds(range, &types[0])?, None),
            Access::Lookups { eq, values, .. } if eq.is_empty() && n == 1 => {
                let ty = types[0].clone();
                let mut keys = Vec::new();
                let mut lists = Vec::new();
                for v in values {
                    match v {
                        Value::Hole { index, text, .. } if g.is_list(*index) => lists.push(g.param(*index, text, format!("&[{}]", ty.text))),
                        v => keys.push(g.value(v, &ty)?.owned()),
                    }
                }
                Ranges::Each { keys, lists, copied: ty.copied(), ty: ty.text }
            }
            _ => return Err(unwritable()),
        };
        Ok((r, key_ty, types))
    };
    // `let keys = ..;`: the keys of an `IN`, sorted and each once, as `query!` reads them.
    let keys_line = |b: &mut Body, keys: &[String], lists: &[String], ty: &str| {
        b.line(format!("let mut keys: Vec<{ty}> = vec![{}];", keys.join(", ")));
        for l in lists {
            b.line(format!("keys.extend_from_slice({l});"));
        }
        b.line("keys.sort();");
        b.line("keys.dedup();");
    };
    let ret;
    match &plan.aggregate {
        Some(q::Aggregate::Groups { index, items }) => {
            let index_const = g.index_const(index);
            let (r, key_ty, types) = ranges(&mut g, index)?;
            let names: Vec<String> = query.group.as_ref().map(|(_, f)| f.iter().map(|f| f.name.text.clone()).collect()).unwrap_or_default();
            // Every sum read: the `SELECT`'s, then the `ORDER BY`'s.
            let sum_of = |f: &FieldRef| from.info.sums.iter().find(|s| s.field.as_deref() == Some(f.name.text.as_str()) && s.by.as_deref() == Some(index.as_str())).map(|s| s.name.clone());
            let mut sums: Vec<String> = items.iter().filter_map(|i| if let q::GroupItem::Sum(s) = i { Some(s.clone()) } else { None }).collect();
            for o in query.order.iter().filter(|o| o.agg == Some(q::Agg::Sum)) {
                if let Some(s) = sum_of(&o.field)
                    && !sums.contains(&s)
                {
                    sums.push(s);
                }
            }
            let sorted = matches!(plan.order, OrderPlan::Sorted(_));
            let want = if sorted { None } else { limit.clone() };
            let group_ty = format!("({key_ty}, usize{})", sums.iter().map(|s| format!(", {}", sum_type(s))).collect::<String>());
            // Each group, with its totals: `(key, count, total..)`.
            let merge = |b: &mut Body, counts: &str| {
                b.open(format!("for (k, n) in {counts} {{"));
                let totals: Vec<String> = (0..sums.len()).map(|j| format!("totals{j}.iter().find(|(g, _)| *g == k).map_or(0, |(_, t)| *t)")).collect();
                b.line(format!("out.push((k, n{}));", totals.iter().map(|t| format!(", {t}")).collect::<String>()));
                b.close("}");
            };
            b.line(format!("let mut out: Vec<{group_ty}> = Vec::new();"));
            match r {
                Ranges::One(bounds, _) => {
                    let n = want.clone().unwrap_or("usize::MAX".into());
                    b.line(format!("let groups = tx.groups_by({index_const}, {}, {n})?;", bounds.text()));
                    if !sums.is_empty() {
                        // With a limit, the totals of only the groups counted.
                        let upto = if want.is_some() {
                            b.open("let Some((last, _)) = groups.last() else {");
                            b.line("return Ok(Vec::new());");
                            b.close("};");
                            let last = if types.iter().all(Ty::copied) { "*last" } else { "last.clone()" };
                            Bounds { from: bounds.from.clone(), to: Some((last.into(), true)) }
                        } else {
                            bounds.clone()
                        };
                        for (j, s) in sums.iter().enumerate() {
                            b.line(format!("let totals{j} = tx.sums_by({}, {}, usize::MAX)?;", sum_const(s), upto.text()));
                        }
                    }
                    merge(&mut b, "groups");
                }
                Ranges::Each { keys, lists, ty, copied } => {
                    keys_line(&mut b, &keys, &lists, &ty);
                    // `k..=k`, cloned unless it's copied or this is its last use.
                    let only = |last: bool| if copied { "k..=k".to_string() } else if last { "k.clone()..=k".to_string() } else { "k.clone()..=k.clone()".to_string() };
                    b.open("for k in keys {");
                    let n = match &want {
                        Some(n) => {
                            b.open(format!("if out.len() >= {n} {{"));
                            b.line("break;");
                            b.close("}");
                            format!("{n} - out.len()")
                        }
                        None => "usize::MAX".into(),
                    };
                    b.line(format!("let groups = tx.groups_by({index_const}, {}, {n})?;", only(sums.is_empty())));
                    if !sums.is_empty() {
                        b.open("if groups.is_empty() {");
                        b.line("continue;");
                        b.close("}");
                    }
                    for (j, s) in sums.iter().enumerate() {
                        b.line(format!("let totals{j} = tx.sums_by({}, {}, usize::MAX)?;", sum_const(s), only(j + 1 == sums.len())));
                    }
                    merge(&mut b, "groups");
                    b.close("}");
                }
            }
            let at = |r: &str, item: &q::GroupItem| -> String {
                match item {
                    q::GroupItem::Part(i) if types.len() > 1 => format!("{r}.0.{i}"),
                    q::GroupItem::Part(_) => format!("{r}.0"),
                    q::GroupItem::Count => format!("{r}.1"),
                    q::GroupItem::Sum(s) => format!("{r}.{}", 2 + sums.iter().position(|x| x == s).unwrap_or(0)),
                }
            };
            if let OrderPlan::Sorted(order) = &plan.order {
                // By each item, then by key, as `query!` sorts.
                let mut cmp = Vec::new();
                for o in order {
                    let item = match o.agg {
                        Some(q::Agg::Count) => q::GroupItem::Count,
                        Some(_) => q::GroupItem::Sum(sum_of(&o.field).unwrap_or_default()),
                        None => q::GroupItem::Part(names.iter().position(|x| *x == o.field.name.text).unwrap_or(0)),
                    };
                    let (x, y) = (at("a", &item), at("b", &item));
                    cmp.push(if o.desc { format!("{y}.cmp(&{x})") } else { format!("{x}.cmp(&{y})") });
                }
                let first = cmp.remove(0);
                let all = cmp.into_iter().fold(first, |a, c| format!("{a}.then_with(|| {c})"));
                b.line(format!("out.sort_by(|a, b| {all}.then_with(|| a.0.cmp(&b.0)));"));
                if let Some(n) = &limit {
                    b.line(format!("out.truncate({n});"));
                }
            }
            // What each group is made into: its items, in the `SELECT`'s order.
            let item_ty = |i: &q::GroupItem| match i {
                q::GroupItem::Part(p) if types.len() > 1 => types[*p].text.clone(),
                q::GroupItem::Part(_) => key_ty.clone(),
                q::GroupItem::Count => "usize".into(),
                q::GroupItem::Sum(s) => sum_type(s),
            };
            let tys: Vec<String> = items.iter().map(item_ty).collect();
            let vals: Vec<String> = items.iter().map(|i| at("g", i)).collect();
            let whole = items.len() == 2 + sums.len() && items.iter().enumerate().all(|(n, i)| at("g", i) == format!("g.{n}")) && types.len() == 1;
            if whole {
                ret = format!("Vec<{group_ty}>");
                b.line("Ok(out)");
            } else if let [one] = vals.as_slice() {
                ret = format!("Vec<{}>", tys[0]);
                b.line(format!("Ok(out.into_iter().map(|g| {one}).collect())"));
            } else {
                ret = format!("Vec<({})>", tys.join(", "));
                b.line(format!("Ok(out.into_iter().map(|g| ({})).collect())", vals.join(", ")));
            }
        }
        Some(q::Aggregate::Sum { sum }) => {
            let c = sum_const(sum);
            ret = sum_type(sum);
            match (&plan.access, sum.as_str()) {
                (Access::Full, _) => b.line(format!("tx.sum({c})")),
                _ => {
                    let index = match &plan.access {
                        Access::Range { key: KeyRef::Index(i), .. } | Access::Lookups { key: KeyRef::Index(i), .. } => i.clone(),
                        _ => return Err("a sum reads an index".into()),
                    };
                    match ranges(&mut g, &index)? {
                        (Ranges::One(_, Some(key)), _, _) => b.line(format!("tx.sum_by({c}, {key})")),
                        (Ranges::One(bounds, None), _, _) => b.line(format!("Ok(tx.sums_by({c}, {}, usize::MAX)?.into_iter().map(|(_, t)| t).sum())", bounds.text())),
                        (Ranges::Each { keys, lists, ty, copied }, _, _) => {
                            keys_line(&mut b, &keys, &lists, &ty);
                            b.line(format!("let mut total: {ret} = 0;"));
                            b.open("for k in keys {");
                            b.line(format!("total += tx.sums_by({c}, {}, usize::MAX)?.into_iter().map(|(_, t)| t).sum::<{ret}>();", if copied { "k..=k" } else { "k.clone()..=k" }));
                            b.close("}");
                            b.line("Ok(total)");
                        }
                    }
                }
            }
        }
        Some(q::Aggregate::End { max }) => {
            let first = if *max { "last" } else { "first" };
            let call = if *max { "max_by" } else { "min_by" };
            match &plan.access {
                Access::Range { key: KeyRef::PrimaryKey, range } => {
                    let ty = g.key_types(&KeyRef::PrimaryKey)?.remove(0);
                    let bounds = match range.eq.first() {
                        Some(v) => {
                            let k = g.value(v, &ty)?.owned();
                            Bounds { from: Some((k.clone(), true)), to: Some((k, true)) }
                        }
                        None => g.bounds(range, &ty)?,
                    };
                    ret = format!("Option<{}>", ty.text);
                    let pk = from.pk().unwrap_or("id");
                    b.line(format!("Ok(tx.{first}_n::<{m}>({}, 1)?.pop().map(|r| r.{pk}))", bounds.text()));
                }
                Access::Range { key: KeyRef::Index(index), .. } | Access::Lookups { key: KeyRef::Index(index), .. } => {
                    let index_const = g.index_const(index);
                    let (r, key_ty, _) = ranges(&mut g, index)?;
                    ret = format!("Option<{key_ty}>");
                    match r {
                        Ranges::One(bounds, _) => b.line(format!("tx.{call}({index_const}, {})", bounds.text())),
                        Ranges::Each { keys, lists, ty, copied } => {
                            keys_line(&mut b, &keys, &lists, &ty);
                            b.open(format!("for k in keys{} {{", if *max { ".into_iter().rev()" } else { "" }));
                            b.open(format!("if let Some(v) = tx.{call}({index_const}, {})? {{", if copied { "k..=k" } else { "k.clone()..=k" }));
                            b.line("return Ok(Some(v));");
                            b.close("}");
                            b.close("}");
                            b.line("Ok(None)");
                        }
                    }
                }
                _ => return Err("`MIN` and `MAX` of the primary key take a range of it, not `IN`".into()),
            }
        }
        Some(q::Aggregate::Count) => {
            ret = "usize".into();
            let counted = match &plan.access {
                Access::Full => format!("tx.count::<{m}>()?"),
                Access::Range { key: key @ KeyRef::Index(name), range } => {
                    let types = g.key_types(key)?;
                    let eq = range.eq.iter().zip(&types).map(|(v, ty)| g.value(v, ty)).collect::<Result<Vec<_>, _>>()?;
                    let k = if eq.len() == 1 { eq[0].key() } else { format!("&({})", eq.iter().map(Val::owned).collect::<Vec<_>>().join(", ")) };
                    format!("tx.count_by({}, {k})?", g.index_const(name))
                }
                _ => return Err("this count is read from rows".into()),
            };
            match &limit {
                Some(n) => b.line(format!("Ok({counted}.min({n}))")),
                None => b.line(counted.trim_end_matches('?')),
            }
        }
        None => return Err("not a query that adds up".into()),
    }
    let mut params = vec!["tx: &mut Tx<'_>".to_string()];
    params.extend(g.params.values().map(|(n, t)| format!("{n}: {t}")));
    let body = b.lines.join("\n");
    let mut uses = vec!["Error"];
    if body.contains("Id::") || g.params.values().any(|(_, t)| t.contains("Id<")) || ret.contains("Id<") {
        uses.push("Id");
    }
    if body.contains("Ref::") || g.params.values().any(|(_, t)| t.contains("Ref<")) || ret.contains("Ref<") {
        uses.push("Ref");
    }
    uses.push("Tx");
    let mut out = format!("use {krate}::{{{}}};\n", uses.join(", "));
    if body.contains("Bound::") {
        out += "use std::ops::Bound;\n";
    }
    out += "\n";
    if let Some(note) = note {
        out += &format!("// Note: {}\n", note.trim_end_matches('.'));
    }
    out += &format!("/// {}\n", text.split_whitespace().collect::<Vec<_>>().join(" "));
    out += &format!("/// Reads: {}.\n", q::explain(plan));
    out += &format!("pub fn query({}) -> Result<{ret}, Error> {{\n{body}\n}}\n", params.join(", "));
    Ok(out)
}

/// The holes that are lists (`IN {list}`).
fn list_holes(e: &Expr, out: &mut Vec<usize>) {
    match e {
        Expr::Or(a, b) | Expr::And(a, b) => {
            list_holes(a, out);
            list_holes(b, out);
        }
        Expr::Not(a, _) => list_holes(a, out),
        Expr::InHole { hole: Value::Hole { index, .. }, .. } => out.push(*index),
        _ => {}
    }
}

/// `index.only(key)`, for a whole key read in pages.
fn only(index: &str, key: &str) -> String {
    format!("{index}.only({key})")
}

/// Whether a read can go on from its last row: not a range of an index made by a function,
/// whose key no field holds.
fn pageable(g: &Gen<'_>, read: &Read) -> bool {
    match read {
        Read::Keys(_) | Read::Whole { .. } => true,
        Read::Index { index, next, .. } => g.rest_of_key(index, next.unwrap_or(0), "r").is_some(),
        _ => false,
    }
}

/// A page's call, first, and after the last row (`row`) of the one before.
fn paged_calls(g: &Gen<'_>, read: &Read, m: &str, row: &str, desc: bool) -> (String, String) {
    let first = if desc { "last" } else { "first" };
    let model = &g.models[0];
    // A `Ref`'s key is its `Id`; a key of several fields is made, so it's owned.
    let reference = model.pk().and_then(|f| model.field(f)).is_some_and(|f| matches!(f.kind, FieldKind::Reference { .. }));
    let pk = if reference { format!("{}.id()", model.key_of(row)) } else { model.key_of(row) };
    let copied = g.key_types(&KeyRef::PrimaryKey).is_ok_and(|t| t.len() > 1 || t[0].pass() == Pass::Copy);
    let owned_pk = if copied { pk.clone() } else { format!("{pk}.clone()") };
    let pk = if reference { pk } else { format!("&{pk}") };
    match read {
        Read::Keys(bounds) => (format!("tx.{first}_n::<{m}>({}, {EDGE_LIMIT})?", bounds.text()), format!("tx.{first}_n::<{m}>({}, {EDGE_LIMIT})?", bounds.past(owned_pk, desc).text())),
        Read::Whole { index, key } => {
            let narrowed = only(index, key);
            let after = Bounds::default().past(owned_pk, desc);
            (format!("tx.{first}_n_by({narrowed}, .., {EDGE_LIMIT})?"), format!("tx.{first}_n_by({narrowed}, {}, {EDGE_LIMIT})?", after.text()))
        }
        Read::Index { index, bounds, next } => {
            let key = g.rest_of_key(index, next.unwrap_or(0), row).unwrap_or_default();
            let past = if desc { "before" } else { "after" };
            (format!("tx.{first}_n_by({index}, {}, {EDGE_LIMIT})?", bounds.text()), format!("tx.{first}_n_by({index}.{past}({key}, {pk}), {}, {EDGE_LIMIT})?", bounds.text()))
        }
        _ => (String::new(), String::new()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tests_are_negated_and_unbracketed_readably() {
        assert_eq!(not("p.discontinued"), "!p.discontinued");
        assert_eq!(not("!p.discontinued"), "p.discontinued");
        assert_eq!(not("!(a || b)"), "a || b");
        assert_eq!(not("p.stock > 5u32"), "!(p.stock > 5u32)");
        assert_eq!(not("(a || b)"), "!(a || b)");
        assert_eq!(unbracketed("(a || b)"), "a || b");
        assert_eq!(unbracketed("(a) || (b)"), "(a) || (b)", "brackets that aren't around the whole");
        assert!(atomic("p.shelf.is_some_and(|v| v > 2)") && !atomic("a && b"));
    }

    #[test]
    fn literals_are_typed_and_rows_named() {
        let ty = |shape: Shape| Ty { text: rust_type(&shape, false), shape };
        assert_eq!(literal(&Literal::Number("5".into()), &ty(Shape::U32)), Ok("5u32".into()));
        assert_eq!(literal(&Literal::Number("-5".into()), &ty(Shape::I64)), Ok("-5i64".into()));
        assert_eq!(literal(&Literal::Number("2".into()), &ty(Shape::F64)), Ok("2.0f64".into()));
        assert_eq!(literal(&Literal::Str("a\"b".into()), &ty(Shape::String)), Ok(r#""a\"b""#.into()));
        assert_eq!(literal(&Literal::Number("3".into()), &ty(Shape::Option(Box::new(Shape::U8)))), Ok("Some(3u8)".into()));
        assert_eq!(literal(&Literal::Str("x".into()), &ty(Shape::Option(Box::new(Shape::String)))), Ok(r#"Some("x".to_string())"#.into()));
        let id = Shape::Id { model: "Customer".into(), key: Box::new(Shape::U64) };
        assert!(literal(&Literal::Number("1".into()), &ty(id)).unwrap_err().contains("{Ref::of(&customer)}"));
        assert!(literal(&Literal::Str("x".into()), &ty(Shape::Date)).unwrap_err().contains("use a hole"));
        assert_eq!((var("Order"), var("OrderLine"), var("Match"), var("Out")), ("order".into(), "order_line".into(), "match_row".into(), "out_row".into()));
    }
}
