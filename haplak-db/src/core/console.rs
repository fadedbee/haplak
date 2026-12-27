//! The data console's pure parts: its commands, how a key is typed and shown, which fields
//! are, and how rows are laid out as text. (`crate::console` answers the commands from a
//! database.)
//!
//! The commands are named after the `Tx` methods that do the same:
//!
//! ```text
//! tables                              every table, and how many rows it has
//! describe Order                      its fields, indexes and references
//! count Order                         how many rows
//! count Order customer 1              how many with a key in an index
//! get Order 17                        one row, by its primary key
//! all Order                           every row (first N, or last N, for some)
//! first 20 Product price_pence 1000..2000
//! last 20 Order                       the newest, first
//! last 20 Order customer 1            one customer's
//! follow Order 17 customer            the row a reference names
//! belonging_to User 1 Order           the rows with a reference to one
//! sum Order total_pence               a sum's total, over the whole table
//! sum_by Order spent 1                a grouped sum's total, for one key (or a range)
//! sums_by Order spent                 each group, with its total
//! log 2                               a slot of the node's log, its transactions decoded
//! ```
//!
//! A key is typed as it is shown: `17`, `brown-betty-4`, `2026-12-24`,
//! `2026-12-24T09:30:00Z`, `none` (an `Option`'s). One of several fields has commas between
//! them (`leeds,2`), and may stop early (`leeds`: every key that starts so). A part with a
//! space, a comma, `..` or a quote in it goes in double quotes, as in JSON. A range is a key
//! alone, `A..B` (up to but not `B`), `A..=B`, `A..`, `..B`, `..=B` or `..`.
//!
//! Pure: no IO, clocks or threads.

use super::envelope::KeyRange;
use super::fields::{FieldDef, FieldsDef, IndexInfo, Shape};
use super::key::{Key, ToKey};
use haplak_db_query::{CmpOp, Expr, FieldRef, Literal, Value as QValue};
use serde_json::Value as J;

/// What a command asks for. Keys and ranges are still text: what they mean depends on the
/// model's types.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    Help,
    Quit,
    Tables,
    Describe { model: String },
    Count { model: String, by: Option<(String, String)> },
    Get { model: String, key: String },
    /// `all`, `first` and `last`.
    List(List),
    Follow { model: String, key: String, field: String },
    BelongingTo { model: String, key: String, other: String },
    /// `sum` (no key) and `sum_by`.
    Sum { model: String, sum: String, key: Option<String> },
    SumsBy { model: String, sum: String, range: String },
    /// A query's rows (`SELECT ..`, or `select FROM ..`), as `query!` would give them.
    Select { query: String },
    /// How a query reads.
    Explain { query: String },
    /// The `Tx` calls that do a query, to paste into an app.
    Rust { query: String },
    /// Slots of the node's log, their transactions decoded.
    Log(LogAsk),
}

/// Which slots of the log `log` shows, and how.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogAsk {
    /// The slots, from (inclusive) and to (exclusive): `None` for the latest few, a line each.
    pub slots: Option<(Option<u64>, Option<u64>)>,
    /// As JSON, for `jq`.
    pub json: bool,
}

/// How many slots `log` lists, with no range.
pub const LOG_LATEST: usize = 10;

/// Some rows of a model, in the order of its primary key or of an index.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct List {
    pub model: String,
    /// The last ones, the last first.
    pub last: bool,
    /// How many (`None`: all of them).
    pub limit: Option<usize>,
    /// The index, for another order than the primary key's.
    pub index: Option<String>,
    pub range: String,
}

pub const HELP: &str = "\
tables                          every table, and how many rows it has
describe MODEL                  its fields, indexes and references
count MODEL [INDEX KEY]         how many rows (with a key in an index)
get MODEL KEY                   one row
all MODEL                       every row
first N MODEL [[INDEX] RANGE]   the first rows, by primary key or an index
last N MODEL [[INDEX] RANGE]    the last ones, the last first (the newest, for a serial key)
follow MODEL KEY FIELD          the row a reference names
belonging_to MODEL KEY OTHER    the rows of OTHER with a reference to one
sum MODEL SUM                   a sum's total, over the whole table
sum_by MODEL SUM KEY            a grouped sum's total for a key (or over a range)
sums_by MODEL SUM [RANGE]       each group of a grouped sum, with its total
SELECT [FIELDS] FROM MODEL ..   the rows a query gives, as query! would (select FROM Order ..)
explain QUERY                   how a query reads: the key or index, and what is filtered
rust QUERY                      the Tx calls that do a query, to paste into an app
log [SLOTS] [--json]            the log: the latest slots, or slots (2, 2..5) in full
quit                            (or ctrl-D)

A range is KEY, A..B, A..=B, A.., ..B or ..=B. A key of several fields has commas between
them, and may stop early: last 20 Order customer_placed_at 1

A query is query!'s: [SELECT ..] FROM Model [JOIN Model [ON ..]] [WHERE ..] [ORDER BY ..]
[LIMIT n], keywords in capitals, strings in double quotes, fields by their Rust names:
SELECT COUNT(*) FROM Order WHERE customer = 3 AND total_pence > 5000";

/// A line's words: split at spaces outside double quotes, which stay in the words.
pub fn words(line: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for part in split(line, |rest| rest.chars().next().filter(|c| c.is_whitespace()).map(char::len_utf8))? {
        if !part.is_empty() {
            out.push(part);
        }
    }
    Ok(out)
}

/// `text`, split wherever `at` finds a separator (giving its length) outside double quotes.
fn split(text: &str, at: impl Fn(&str) -> Option<usize>) -> Result<Vec<String>, String> {
    let (mut out, mut part, mut quoted, mut i) = (Vec::new(), String::new(), false, 0);
    while let Some(c) = text[i..].chars().next() {
        if !quoted && let Some(n) = at(&text[i..]) {
            out.push(std::mem::take(&mut part));
            i += n;
            continue;
        }
        part.push(c);
        i += c.len_utf8();
        if c == '"' {
            quoted = !quoted;
        } else if quoted && c == '\\' && let Some(escaped) = text[i..].chars().next() {
            part.push(escaped);
            i += escaped.len_utf8();
        }
    }
    if quoted {
        return Err("a double quote isn't closed".into());
    }
    out.push(part);
    Ok(out)
}

/// Reads a command; `None` for an empty line.
pub fn parse(line: &str) -> Result<Option<Command>, String> {
    // A query is the rest of the line, as written.
    let trimmed = line.trim();
    let (first, rest) = trimmed.split_once(char::is_whitespace).unwrap_or((trimmed, ""));
    let rest = rest.trim().to_string();
    let starts_with_from = rest.split_whitespace().next().is_some_and(|w| w.eq_ignore_ascii_case("FROM"));
    match first.to_lowercase().as_str() {
        "select" if rest.is_empty() => return Err("usage: SELECT [FIELDS] FROM MODEL .. (or select FROM MODEL ..)".into()),
        "select" if starts_with_from => return Ok(Some(Command::Select { query: rest })),
        "select" => return Ok(Some(Command::Select { query: format!("SELECT {rest}") })),
        "explain" | "rust" if rest.is_empty() => return Err(format!("usage: {} QUERY", first.to_lowercase())),
        "explain" => return Ok(Some(Command::Explain { query: rest })),
        "rust" => return Ok(Some(Command::Rust { query: rest })),
        _ => {}
    }
    let words = words(line)?;
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    let own = |s: &str| s.to_string();
    let Some((&command, rest)) = words.split_first() else { return Ok(None) };
    let some_rows = |last: bool| -> Result<Command, String> {
        let [n, model, rest @ ..] = rest else { return Err(format!("{command} how many of what? ({command} 20 Order)")) };
        let limit = Some(n.parse().map_err(|_| format!("{n:?} isn't a number of rows ({command} 20 Order)"))?);
        let (index, range) = match rest {
            [] => (None, ".."),
            [range] => (None, *range),
            [index, range] => (Some(own(index)), *range),
            _ => return Err(format!("too much after {command} {n} {model}: an index and a range, or a range")),
        };
        Ok(Command::List(List { model: own(model), last, limit, index, range: own(range) }))
    };
    Ok(Some(match (command.to_lowercase().as_str(), rest) {
        ("help" | "?", _) => Command::Help,
        ("quit" | "exit", []) => Command::Quit,
        ("tables", []) => Command::Tables,
        ("describe", [model]) => Command::Describe { model: own(model) },
        ("count", [model]) => Command::Count { model: own(model), by: None },
        ("count", [model, index, key]) => Command::Count { model: own(model), by: Some((own(index), own(key))) },
        ("get", [model, key]) => Command::Get { model: own(model), key: own(key) },
        ("all", [model]) => Command::List(List { model: own(model), last: false, limit: None, index: None, range: "..".into() }),
        ("first", _) => some_rows(false)?,
        ("last", _) => some_rows(true)?,
        ("follow", [model, key, field]) => Command::Follow { model: own(model), key: own(key), field: own(field) },
        ("belonging_to", [model, key, other]) => Command::BelongingTo { model: own(model), key: own(key), other: own(other) },
        ("sum", [model, sum]) => Command::Sum { model: own(model), sum: own(sum), key: None },
        ("sum_by", [model, sum, key]) => Command::Sum { model: own(model), sum: own(sum), key: Some(own(key)) },
        ("sums_by", [model, sum]) => Command::SumsBy { model: own(model), sum: own(sum), range: "..".into() },
        ("sums_by", [model, sum, range]) => Command::SumsBy { model: own(model), sum: own(sum), range: own(range) },
        ("log", _) => log_ask(rest)?,
        (known, _) => match HELP.lines().find(|l| l.split(' ').next() == Some(known)) {
            Some(usage) => return Err(format!("usage: {}", usage.split("   ").next().unwrap_or(usage).trim())),
            None => return Err(format!("no command {command:?} (help lists them)")),
        },
    }))
}

/// `log`'s words: a range of slots, `--json`, both or neither.
fn log_ask(words: &[&str]) -> Result<Command, String> {
    let json = words.contains(&"--json");
    let slots = match words.iter().filter(|w| **w != "--json").collect::<Vec<_>>()[..] {
        [] => None,
        [range] => Some(slot_range(range)?),
        _ => return Err("usage: log [SLOTS] [--json], as log 2 or log 2..5".into()),
    };
    Ok(Command::Log(LogAsk { slots, json }))
}

/// Slots typed as a range (`2`, `2..5`, `2..=5`, `2..`, `..5`, `..=5`, `..`): from (inclusive)
/// and to (exclusive).
pub fn slot_range(text: &str) -> Result<(Option<u64>, Option<u64>), String> {
    let slot = |t: &str| t.parse::<u64>().map_err(|_| format!("{t:?} isn't a slot: log 2, or log 2..5"));
    let bound = |t: &str| if t.is_empty() { Ok(None) } else { slot(t).map(Some) };
    let Some((from, to)) = text.split_once("..") else {
        let n = slot(text)?;
        return Ok((Some(n), Some(n.saturating_add(1))));
    };
    let to = match to.strip_prefix('=') {
        Some(through) => bound(through)?.map(|n| n.saturating_add(1)),
        None => bound(to)?,
    };
    Ok((bound(from)?, to))
}

/// A part of a key as typed: what is in its quotes, if it has them.
fn unquoted(text: &str) -> Result<String, String> {
    match text.starts_with('"') {
        true => serde_json::from_str(text).map_err(|_| format!("{text} isn't a string in double quotes")),
        false => Ok(text.to_string()),
    }
}

/// The bytes of a key typed as `text`, for keys of `shape`. Of one over several fields, the
/// first few will do: the bytes are then what every such key starts with.
pub fn key_bytes(shape: &Shape, text: &str) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    match shape {
        Shape::Tuple(shapes) => {
            let parts = split(text, |rest| rest.starts_with(',').then_some(1))?;
            if parts.len() > shapes.len() {
                return Err(format!("{text}: the key has {} parts, not {}", shapes.len(), parts.len()));
            }
            for (shape, part) in shapes.iter().zip(&parts) {
                write_part(shape, part, &mut out)?;
            }
        }
        _ => write_part(shape, text, &mut out)?,
    }
    Ok(out)
}

fn write_part(shape: &Shape, text: &str, out: &mut Vec<u8>) -> Result<(), String> {
    macro_rules! number {
        ($t:ty) => {
            text.parse::<$t>().map_err(|_| format!("{text:?} isn't a {}", stringify!($t)))?.write_key(out)
        };
    }
    match shape {
        Shape::Id { key, .. } => write_part(key, text, out)?,
        Shape::Option(_) if text == "none" => out.push(0),
        Shape::Option(inner) => {
            out.push(1);
            write_part(inner, text, out)?;
        }
        Shape::String => unquoted(text)?.write_key(out),
        Shape::Char => unquoted(text)?.parse::<char>().map_err(|_| format!("{text:?} isn't one character"))?.write_key(out),
        Shape::Bool => number!(bool),
        Shape::U8 => number!(u8),
        Shape::U16 => number!(u16),
        Shape::U32 => number!(u32),
        Shape::U64 => number!(u64),
        Shape::U128 => number!(u128),
        Shape::I8 => number!(i8),
        Shape::I16 => number!(i16),
        Shape::I32 => number!(i32),
        Shape::I64 => number!(i64),
        Shape::I128 => number!(i128),
        Shape::F32 => number!(f32),
        Shape::F64 => number!(f64),
        Shape::Date => text.parse::<super::time::Date>().map_err(|_| format!("{text:?} isn't a date, as 2026-12-24 is"))?.write_key(out),
        Shape::Time(_) => time(text)?.write_key(out),
        _ => {
            // A type of the app's own: only its bytes are known.
            let hex = text.strip_prefix("0x").ok_or("this key's type isn't one the console can read: give its bytes, as 0x1f03..")?;
            out.extend_from_slice(Key::from_hex(hex)?.as_bytes());
        }
    }
    Ok(())
}

/// A time, as ms since 1970: `2026-12-24T09:30:00Z`, or a date (its start, in UTC).
fn time(text: &str) -> Result<u64, String> {
    if let Ok(d) = text.parse::<super::time::Date>() {
        return Ok(d.at_hour(0).unix_ms());
    }
    let t: jiff::Timestamp = text.parse().map_err(|_| format!("{text:?} isn't a time, as 2026-12-24T09:30:00Z is"))?;
    u64::try_from(t.as_millisecond()).map_err(|_| format!("{text} is before 1970"))
}

/// The keys a range typed as `text` covers, of an index (or a primary key) of `shape`.
pub fn key_range(shape: &Shape, text: &str) -> Result<KeyRange, String> {
    let sides = split(text, |rest| rest.starts_with("..").then_some(2))?;
    let start = |t: &str| -> Result<KeyRange, String> { Ok(KeyRange::all().under(&key_bytes(shape, t)?)) };
    Ok(match sides.as_slice() {
        [key] => start(key)?,
        [from, to] => KeyRange {
            from: if from.is_empty() { None } else { start(from)?.from },
            // Up to a key is up to the start of what it covers; up to and with it, to the end.
            to: match to.strip_prefix('=') {
                _ if to.is_empty() => None,
                Some(to) => start(to)?.to,
                None => start(to)?.from,
            },
        },
        _ => return Err(format!("{text} isn't a range: A..B has one `..`")),
    })
}

/// The key bytes of a value as serde writes it, of a field or key of `shape` (references'
/// keys resolved): what `query!` compares as Rust does. `None` for one the console can't
/// compare: a type of the app's own, a list or a map.
pub fn json_key(shape: &Shape, value: &J) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    write_json(shape, value, &mut out)?;
    Some(out)
}

fn write_json(shape: &Shape, value: &J, out: &mut Vec<u8>) -> Option<()> {
    macro_rules! int {
        ($t:ty, $get:ident) => {
            <$t>::try_from(value.$get()?).ok()?.write_key(out)
        };
    }
    match (shape, value) {
        (Shape::Option(_), J::Null) => out.push(0),
        (Shape::Option(inner), v) => {
            out.push(1);
            write_json(inner, v, out)?;
        }
        (Shape::Id { key, .. }, v) => write_json(key, v, out)?,
        (Shape::Bool, J::Bool(b)) => b.write_key(out),
        (Shape::U8, _) => int!(u8, as_u64),
        (Shape::U16, _) => int!(u16, as_u64),
        (Shape::U32, _) => int!(u32, as_u64),
        (Shape::U64, _) => value.as_u64()?.write_key(out),
        (Shape::U128, v) => serde_json::from_value::<u128>(v.clone()).ok()?.write_key(out),
        (Shape::I8, _) => int!(i8, as_i64),
        (Shape::I16, _) => int!(i16, as_i64),
        (Shape::I32, _) => int!(i32, as_i64),
        (Shape::I64, _) => value.as_i64()?.write_key(out),
        (Shape::I128, v) => serde_json::from_value::<i128>(v.clone()).ok()?.write_key(out),
        (Shape::F32, _) => (value.as_f64()? as f32).write_key(out),
        (Shape::F64, _) => value.as_f64()?.write_key(out),
        (Shape::Char, J::String(s)) => s.parse::<char>().ok()?.write_key(out),
        (Shape::String, J::String(s)) => s.write_key(out),
        (Shape::Date, J::String(s)) => s.parse::<super::time::Date>().ok()?.write_key(out),
        (Shape::Time(_), _) => value.as_u64()?.write_key(out),
        (Shape::Tuple(shapes), J::Array(parts)) if shapes.len() == parts.len() => {
            for (shape, part) in shapes.iter().zip(parts) {
                write_json(shape, part, out)?;
            }
        }
        _ => return None,
    }
    Some(())
}

/// A query's literal, as written.
pub fn literal_text(lit: &Literal) -> String {
    match lit {
        Literal::Number(n) => n.clone(),
        Literal::Str(s) => J::String(s.clone()).to_string(),
        Literal::Bool(b) => if *b { "TRUE".into() } else { "FALSE".into() },
    }
}

/// The key bytes of a query's literal, for a field or key of `shape`: an `Option`'s `Some`.
/// A literal of the wrong kind (a string for a number) is refused.
pub fn literal_key(shape: &Shape, lit: &Literal) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    write_literal(shape, lit, &mut out)?;
    Ok(out)
}

fn write_literal(shape: &Shape, lit: &Literal, out: &mut Vec<u8>) -> Result<(), String> {
    let text = match (shape, lit) {
        (Shape::Option(inner), _) => {
            out.push(1);
            return write_literal(inner, lit, out);
        }
        (Shape::Id { key, .. }, _) => return write_literal(key, lit, out),
        (Shape::String | Shape::Char, Literal::Str(s)) => J::String(s.clone()).to_string(),
        (Shape::Date | Shape::Time(_), Literal::Str(s)) => s.clone(),
        (Shape::Time(_), Literal::Number(n)) => {
            n.parse::<u64>().map_err(|_| format!("{n} isn't a time: give one as \"2026-12-24T09:30:00Z\", or milliseconds since 1970"))?.write_key(out);
            return Ok(());
        }
        (Shape::Bool, Literal::Bool(b)) => b.to_string(),
        (Shape::U8 | Shape::U16 | Shape::U32 | Shape::U64 | Shape::U128 | Shape::I8 | Shape::I16 | Shape::I32 | Shape::I64 | Shape::I128 | Shape::F32 | Shape::F64, Literal::Number(n)) => n.clone(),
        _ => return Err(format!("{} isn't a {}", literal_text(lit), shape_text(shape))),
    };
    write_part(shape, &text, out)
}

/// A field's shape and value, as `passes` asks for them.
pub type FieldValue<'f> = &'f dyn Fn(&FieldRef) -> Result<(Shape, J), String>;

/// Whether a row passes `e`, given each field's shape (references' keys resolved) and value
/// as serde writes it. It means what it means in `query!`: an `Option` compares its `Some`
/// with a value (`None` below every `Some`), and values compare as their keys do.
pub fn passes(e: &Expr, field: FieldValue<'_>) -> Result<bool, String> {
    let key_of = |f: &FieldRef| -> Result<(Shape, J, Vec<u8>), String> {
        let (shape, value) = field(f)?;
        let key = json_key(&shape, &value).ok_or_else(|| format!("{} is a {}, which the console can't compare", f.text(), shape_text(&shape)))?;
        Ok((shape, value, key))
    };
    let lit = |shape: &Shape, v: &QValue| match v {
        QValue::Literal(lit, _) => literal_key(shape, lit),
        QValue::Hole { text, .. } => Err(format!("{{{text}}}: values here are literals")),
    };
    Ok(match e {
        Expr::Or(a, b) => passes(a, field)? || passes(b, field)?,
        Expr::And(a, b) => passes(a, field)? && passes(b, field)?,
        Expr::Not(a, _) => !passes(a, field)?,
        Expr::Cmp { field: f, op, value } => {
            let (shape, _, key) = key_of(f)?;
            let o = key.cmp(&lit(&shape, value)?);
            match op {
                CmpOp::Eq => o.is_eq(),
                CmpOp::Ne => o.is_ne(),
                CmpOp::Lt => o.is_lt(),
                CmpOp::Le => o.is_le(),
                CmpOp::Gt => o.is_gt(),
                CmpOp::Ge => o.is_ge(),
            }
        }
        Expr::Between { field: f, low, high } => {
            let (shape, _, key) = key_of(f)?;
            lit(&shape, low)? <= key && key <= lit(&shape, high)?
        }
        Expr::In { field: f, values } => {
            let (shape, _, key) = key_of(f)?;
            let mut any = false;
            for v in values {
                any |= lit(&shape, v)? == key;
            }
            any
        }
        Expr::InHole { field: f, .. } => return Err(format!("{} IN {{..}}: values here are literals", f.text())),
        Expr::Like { field: f, prefix, .. } => match field(f)? {
            (Shape::String | Shape::Option(_), J::String(s)) => s.starts_with(prefix.as_str()),
            (Shape::Option(_), J::Null) => false,
            (shape, _) => return Err(format!("{} is a {}: LIKE takes a string", f.text(), shape_text(&shape))),
        },
        Expr::IsNull { field: f, not } => match field(f)? {
            (Shape::Option(_), v) => v.is_null() != *not,
            _ => return Err(format!("`{}` isn't an `Option`, so it is never NULL", f.name.text)),
        },
        Expr::Field(f) => match field(f)? {
            (Shape::Bool | Shape::Option(_), v) => v == J::Bool(true),
            (shape, _) => return Err(format!("{} is a {}, not a bool", f.text(), shape_text(&shape))),
        },
    })
}

/// A value as a key's part is typed: in quotes if it must be.
fn quoted(text: String) -> String {
    let plain = !text.is_empty() && text != "none" && !text.contains(|c: char| c.is_whitespace() || c.is_control() || matches!(c, ',' | '"')) && !text.contains("..") && !text.starts_with('=');
    if plain { text } else { J::String(text).to_string() }
}

/// A key (given as serde writes its value) as it is typed.
pub fn key_text(shape: &Shape, value: &J) -> String {
    match (shape, value) {
        (Shape::Tuple(shapes), J::Array(parts)) => shapes.iter().zip(parts).map(|(s, p)| key_text(s, p)).collect::<Vec<_>>().join(","),
        (Shape::Id { key, .. }, v) => key_text(key, v),
        (Shape::Option(_), J::Null) => "none".into(),
        (Shape::Option(inner), v) => key_text(inner, v),
        (Shape::String | Shape::Char, J::String(s)) => quoted(s.clone()),
        _ => value_text(shape, value),
    }
}

/// A value as it is shown: a time as one, a string as it is, and what has no better form as
/// JSON.
pub fn value_text(shape: &Shape, value: &J) -> String {
    match (shape, value) {
        (Shape::Option(_), J::Null) => "none".into(),
        (Shape::Option(inner), v) => value_text(inner, v),
        (Shape::Id { key, .. }, v) => value_text(key, v),
        (Shape::Time(_), J::Number(n)) => n.as_u64().map_or_else(|| n.to_string(), |ms| super::time::ClusterTime::from_unix_ms(ms).to_string()),
        (_, J::String(s)) if s.is_empty() => "\"\"".into(),
        (_, J::String(s)) => s.clone(),
        (_, v) => v.to_string(),
    }
}

/// A field of a row, as it may be shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shown {
    pub name: String,
    pub value: ShownValue,
    /// The row it names, for a reference: its model, and its key as typed.
    pub names: Option<(String, String)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShownValue {
    Text(String),
    /// Marked `#[export(skip)]`, and hidden fields weren't asked for.
    Hidden,
    /// Marked `#[secret]`: never shown.
    Secret,
}

impl std::fmt::Display for ShownValue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            ShownValue::Text(t) => t,
            ShownValue::Hidden => "(hidden)",
            ShownValue::Secret => "(secret)",
        })
    }
}

/// Why a field can't be shown, if it can't.
pub(crate) fn withheld(f: &FieldDef, show_hidden: bool) -> Option<ShownValue> {
    if f.secret {
        Some(ShownValue::Secret)
    } else if f.export_skip && !show_hidden {
        Some(ShownValue::Hidden)
    } else {
        None
    }
}

/// Whether rows may be looked up by an index: not by one made from a field that isn't shown,
/// as looking up every guess would show it. (One made from the whole row may hold any of
/// them.)
pub fn may_look_up(fields: &FieldsDef, index: &IndexInfo, show_hidden: bool) -> bool {
    let over = |f: &FieldDef| index.fields.contains(&f.name) || (index.by.is_some() && index.fields.is_empty());
    !fields.fields.iter().any(|f| over(f) && withheld(f, show_hidden).is_some())
}

/// A row's fields, in the order the model declares them. `row` is as serde writes it.
pub fn shown(fields: &FieldsDef, row: &J, show_hidden: bool) -> Vec<Shown> {
    let mut out = Vec::new();
    for f in fields.fields.iter().filter(|f| !f.flatten) {
        let value = row.get(&f.name).unwrap_or(&J::Null);
        let shown = match withheld(f, show_hidden) {
            Some(w) => Shown { name: f.name.clone(), value: w, names: None },
            None => Shown { name: f.name.clone(), value: ShownValue::Text(value_text(&f.shape, value)), names: reference(&f.shape, value) },
        };
        out.push(shown);
    }
    // A flattened field's own fields are beside the others, and nothing says which are whose: if
    // one such field is withheld, they all are.
    if let J::Object(all) = row {
        let held = fields.fields.iter().filter(|f| f.flatten).find_map(|f| withheld(f, show_hidden));
        for (name, value) in all.iter().filter(|(n, _)| !fields.fields.iter().any(|f| !f.flatten && f.name == **n)) {
            let value = held.clone().unwrap_or_else(|| ShownValue::Text(value_text(&Shape::Json, value)));
            out.push(Shown { name: name.clone(), value, names: None });
        }
    }
    out
}

/// The row a reference names.
fn reference(shape: &Shape, value: &J) -> Option<(String, String)> {
    match (shape, value) {
        (_, J::Null) => None,
        (Shape::Option(inner), v) => reference(inner, v),
        (Shape::Id { model, key }, v) => Some((model.clone(), key_text(key, v))),
        _ => None,
    }
}

/// The most of a value shown in a table of rows.
const CELL: usize = 40;

/// A value on one line, cut short if it's long.
pub fn cell(text: &str) -> String {
    let line: String = text.chars().flat_map(|c| if c.is_control() { c.escape_default().collect::<Vec<_>>() } else { vec![c] }).collect();
    if line.chars().count() <= CELL { line } else { line.chars().take(CELL - 1).chain(['…']).collect() }
}

/// Rows under their column's names, in columns as wide as they need.
pub fn table(heads: &[String], rows: &[Vec<String>]) -> String {
    let rows: Vec<Vec<String>> = rows.iter().map(|r| r.iter().map(|c| cell(c)).collect()).collect();
    let width = |i: usize| rows.iter().map(|r| r.get(i).map_or(0, |c| c.chars().count())).chain([heads[i].chars().count()]).max().unwrap_or(0);
    let widths: Vec<usize> = (0..heads.len()).map(width).collect();
    let line = |cells: &[String]| {
        let padded: Vec<String> = cells.iter().zip(&widths).map(|(c, w)| format!("{c}{}", " ".repeat(w - c.chars().count()))).collect();
        padded.join("  ").trim_end().to_string()
    };
    let rule: Vec<String> = widths.iter().map(|w| "-".repeat(*w)).collect();
    [line(heads), line(&rule)].into_iter().chain(rows.iter().map(|r| line(r))).collect::<Vec<_>>().join("\n")
}

/// One row, a field to a line, each in full.
pub fn one(fields: &[Shown]) -> String {
    let width = fields.iter().map(|f| f.name.chars().count()).max().unwrap_or(0);
    let line = |f: &Shown| {
        let pad = " ".repeat(width - f.name.chars().count());
        let names = f.names.as_ref().map(|(m, k)| format!("  -> {m} {k}")).unwrap_or_default();
        format!("{}{pad}  {}{names}", f.name, f.value)
    };
    fields.iter().map(line).collect::<Vec<_>>().join("\n")
}

/// `1 row`, `2 rows`.
pub fn rows_text(n: u64) -> String {
    if n == 1 { "1 row".into() } else { format!("{n} rows") }
}

/// A shape, as `describe` names it.
pub fn shape_text(shape: &Shape) -> String {
    match shape {
        Shape::Option(s) => format!("Option<{}>", shape_text(s)),
        Shape::Seq(s) => format!("Vec<{}>", shape_text(s)),
        Shape::Map(k, v) => format!("map of {} to {}", shape_text(k), shape_text(v)),
        Shape::Tuple(parts) => format!("({})", parts.iter().map(shape_text).collect::<Vec<_>>().join(", ")),
        Shape::Id { model, .. } => format!("names a {model}"),
        Shape::Time(s) => format!("{s:?}Time"),
        Shape::String | Shape::Date | Shape::Blob => format!("{shape:?}"),
        Shape::Json => "JSON".into(),
        other => format!("{other:?}").to_lowercase(),
    }
}

#[cfg(test)]
mod tests {
    use super::super::fields::TimeSource;
    use super::*;

    #[test]
    fn log_takes_slots_as_a_range_and_json_on_request() {
        let ask = |line: &str| match parse(line) {
            Ok(Some(Command::Log(ask))) => Ok((ask.slots, ask.json)),
            Ok(other) => panic!("{line}: {other:?}"),
            Err(e) => Err(e),
        };
        assert_eq!(ask("log"), Ok((None, false)));
        assert_eq!(ask("log --json"), Ok((None, true)));
        assert_eq!(ask("log 2"), Ok((Some((Some(2), Some(3))), false)));
        assert_eq!(ask("log 2..5 --json"), Ok((Some((Some(2), Some(5))), true)));
        assert_eq!(ask("log --json 2..=5"), Ok((Some((Some(2), Some(6))), true)));
        assert_eq!(ask("log 7.."), Ok((Some((Some(7), None)), false)));
        assert_eq!(ask("log ..=3"), Ok((Some((None, Some(4))), false)));
        assert_eq!(ask("log .."), Ok((Some((None, None)), false)));
        assert!(ask("log two").unwrap_err().contains("isn't a slot"));
        assert!(ask("log 2 3").unwrap_err().contains("usage: log"));
    }

    #[test]
    fn values_and_literals_key_as_rust_does() {
        use serde_json::json;
        let opt = |s: Shape| Shape::Option(Box::new(s));
        assert_eq!(json_key(&opt(Shape::U32), &json!(5)), Some(Some(5u32).to_key().0));
        assert_eq!(json_key(&opt(Shape::U32), &J::Null), Some(None::<u32>.to_key().0));
        assert_eq!(json_key(&Shape::I64, &json!(-3)), Some((-3i64).to_key().0));
        assert_eq!(json_key(&Shape::String, &json!("a\u{0}b")), Some("a\0b".to_key().0));
        assert_eq!(json_key(&Shape::Date, &json!("2026-12-24")), Some("2026-12-24".parse::<super::super::time::Date>().unwrap().to_key().0));
        assert_eq!(json_key(&Shape::Id { model: "U".into(), key: Box::new(Shape::U64) }, &json!(7)), Some(7u64.to_key().0));
        assert_eq!(json_key(&Shape::Json, &json!({"a": 1})), None, "an app's own type");
        assert_eq!(json_key(&Shape::U8, &json!(300)), None, "out of range");
        assert_eq!(literal_key(&opt(Shape::U32), &Literal::Number("5".into())).unwrap(), Some(5u32).to_key().0);
        assert_eq!(literal_key(&Shape::String, &Literal::Str("x\"y".into())).unwrap(), "x\"y".to_key().0);
        assert_eq!(literal_key(&Shape::F64, &Literal::Number("-1.5".into())).unwrap(), (-1.5f64).to_key().0);
        assert!(literal_key(&Shape::U32, &Literal::Str("5".into())).unwrap_err().contains("\"5\" isn't a u32"));
        assert!(literal_key(&Shape::String, &Literal::Number("5".into())).unwrap_err().contains("5 isn't a String"));
        assert!(literal_key(&Shape::U8, &Literal::Number("300".into())).is_err());
    }

    #[test]
    fn a_row_passes_a_where_as_rust_would_judge_it() {
        use haplak_db_query::{lex, parse, Dialect};
        use serde_json::json;
        let row = json!({"stock": 3, "added": null, "name": "Brown Betty", "on": true, "tags": [1]});
        let shapes = [("stock", Shape::U32), ("added", Shape::Option(Box::new(Shape::U64))), ("name", Shape::String), ("on", Shape::Bool), ("tags", Shape::Seq(Box::new(Shape::U8)))];
        let field = |f: &FieldRef| -> Result<(Shape, J), String> {
            let (_, shape) = shapes.iter().find(|(n, _)| *n == f.name.text).ok_or("no field")?;
            Ok((shape.clone(), row[&f.name.text].clone()))
        };
        let judge = |w: &str| {
            let q = parse(&lex(&format!("FROM P WHERE {w}")).unwrap(), Dialect::Console).unwrap();
            passes(&q.filter.unwrap().1, &field)
        };
        for (w, want) in [
            ("stock < 5 AND on", true),
            ("stock BETWEEN 4 AND 9", false),
            ("stock IN (1, 3)", true),
            // `None` is below every `Some`.
            ("added < 1", true),
            ("added >= 0", false),
            ("added IS NULL AND NOT added IS NOT NULL", true),
            (r#"name LIKE "Brown%" OR stock = 0"#, true),
            ("added != 2", true),
        ] {
            assert_eq!(judge(w), Ok(want), "{w}");
        }
        assert!(judge("tags = 1").unwrap_err().contains("can't compare"));
        assert!(judge("stock IS NULL").unwrap_err().contains("isn't an `Option`"));
        assert!(judge(r#"stock = "3""#).unwrap_err().contains("isn't a u32"));
        assert!(judge("stock LIKE \"3%\"").unwrap_err().contains("LIKE takes a string"));
    }
    use proptest::prelude::*;
    use serde_json::json;

    fn list(model: &str, last: bool, limit: Option<usize>, index: Option<&str>, range: &str) -> Command {
        Command::List(List { model: model.into(), last, limit, index: index.map(String::from), range: range.into() })
    }

    #[test]
    fn commands_are_read() {
        let ok = |line: &str| parse(line).unwrap().unwrap();
        assert_eq!(parse("  ").unwrap(), None);
        assert_eq!(ok("tables"), Command::Tables);
        assert_eq!(ok(" Count  Order "), Command::Count { model: "Order".into(), by: None });
        assert_eq!(ok("count Order customer 1"), Command::Count { model: "Order".into(), by: Some(("customer".into(), "1".into())) });
        assert_eq!(ok(r#"get Page "a b""#), Command::Get { model: "Page".into(), key: r#""a b""#.into() });
        assert_eq!(ok("all Order"), list("Order", false, None, None, ".."));
        assert_eq!(ok("last 20 Order"), list("Order", true, Some(20), None, ".."));
        assert_eq!(ok("last 20 Order ..17"), list("Order", true, Some(20), None, "..17"));
        assert_eq!(ok("first 5 Product price_pence 100..=200"), list("Product", false, Some(5), Some("price_pence"), "100..=200"));
        assert_eq!(ok("belonging_to User 1 Order"), Command::BelongingTo { model: "User".into(), key: "1".into(), other: "Order".into() });
        assert_eq!(ok("sum Order total_pence"), Command::Sum { model: "Order".into(), sum: "total_pence".into(), key: None });
        assert_eq!(ok("sum_by Order spent 1..3"), Command::Sum { model: "Order".into(), sum: "spent".into(), key: Some("1..3".into()) });
        assert_eq!(ok("sums_by Order spent"), Command::SumsBy { model: "Order".into(), sum: "spent".into(), range: "..".into() });
        assert!(parse("sum_by Order").unwrap_err().contains("usage: sum_by MODEL SUM KEY"));
        let e = |line: &str| parse(line).unwrap_err();
        assert!(e("last Order").contains("last 20 Order") && e("last x Order").contains("isn't a number"));
        assert!(e("get Order").contains("usage: get MODEL KEY"), "{}", e("get Order"));
        assert_eq!(ok("select * FROM Order  LIMIT 3"), Command::Select { query: "SELECT * FROM Order  LIMIT 3".into() });
        assert_eq!(ok("SELECT COUNT(*) FROM Order"), Command::Select { query: "SELECT COUNT(*) FROM Order".into() });
        assert_eq!(ok("select from Order"), Command::Select { query: "from Order".into() });
        assert_eq!(ok("explain FROM Order"), Command::Explain { query: "FROM Order".into() });
        assert_eq!(ok("rust FROM Order WHERE customer = {c}"), Command::Rust { query: "FROM Order WHERE customer = {c}".into() });
        assert!(e("select").contains("usage: SELECT"));
        assert!(e("rust").contains("usage: rust QUERY"));
        assert!(e(r#"get Page "a"#).contains("isn't closed"));
    }

    fn id(model: &str, key: Shape) -> Shape {
        Shape::Id { model: model.into(), key: Box::new(key) }
    }

    #[test]
    fn keys_are_typed_as_they_are_shown() {
        let time = Shape::Time(TimeSource::Agreed);
        for (shape, value, text, key) in [
            (Shape::U64, json!(17), "17", 17u64.to_key()),
            (Shape::I32, json!(-5), "-5", (-5i32).to_key()),
            (Shape::String, json!("brown-betty-4"), "brown-betty-4", "brown-betty-4".to_key()),
            (Shape::String, json!("a, \"b\"..c"), r#""a, \"b\"..c""#, "a, \"b\"..c".to_key()),
            (Shape::String, json!(""), "\"\"", "".to_key()),
            (Shape::Option(Box::new(Shape::String)), J::Null, "none", None::<String>.to_key()),
            (Shape::Option(Box::new(Shape::String)), json!("none"), "\"none\"", Some("none").to_key()),
            (id("User", Shape::U64), json!(3), "3", 3u64.to_key()),
            (time.clone(), json!(1_764_000_000_123u64), "2025-11-24T16:00:00.123Z", 1_764_000_000_123u64.to_key()),
            (Shape::Date, json!("2026-12-24"), "2026-12-24", super::super::time::Date::new(2026, 12, 24).unwrap().to_key()),
            (Shape::Tuple(vec![Shape::String, Shape::U32]), json!(["le,eds", 2]), r#""le,eds",2"#, ("le,eds", 2u32).to_key()),
        ] {
            assert_eq!(key_text(&shape, &value), text);
            assert_eq!(Key(key_bytes(&shape, text).unwrap()), key, "{text}");
        }
        assert_eq!(key_bytes(&time, "2026-12-24"), key_bytes(&time, "2026-12-24T00:00:00Z"));
        assert!(key_bytes(&Shape::U64, "ann").unwrap_err().contains("isn't a u64"));
        assert!(key_bytes(&time, "yesterday").unwrap_err().contains("2026-12-24T09:30:00Z"));
        assert!(key_bytes(&Shape::Tuple(vec![Shape::U8]), "1,2").unwrap_err().contains("1 parts, not 2"));
        assert!(key_bytes(&Shape::Json, "x").unwrap_err().contains("0x"));
        assert_eq!(key_bytes(&Shape::Json, "0x1f03"), Ok(vec![0x1f, 3]));
    }

    #[test]
    fn ranges_cover_what_they_say() {
        let within = |shape: &Shape, text: &str, k: &Key| key_range(shape, text).unwrap().contains(k);
        let n = |text: &str| (0u64..9).filter(|k| within(&Shape::U64, text, &k.to_key())).collect::<Vec<_>>();
        assert_eq!((n("3"), n("3..5"), n("3..=5")), (vec![3], vec![3, 4], vec![3, 4, 5]));
        assert_eq!((n("7.."), n("..2"), n("..=2"), n("..").len()), (vec![7, 8], vec![0, 1], vec![0, 1, 2], 9));
        // Of several fields, the first narrows it.
        let pair = Shape::Tuple(vec![Shape::U8, Shape::U8]);
        let all: Vec<(u8, u8)> = (0..4).flat_map(|a| (0..4).map(move |b| (a, b))).collect();
        let p = |text: &str| all.iter().copied().filter(|k| within(&pair, text, &k.to_key())).collect::<Vec<_>>();
        assert_eq!(p("2"), [(2, 0), (2, 1), (2, 2), (2, 3)]);
        assert_eq!(p("2,1..2,3"), [(2, 1), (2, 2)]);
        assert_eq!(p("2,3..=3"), [(2, 3), (3, 0), (3, 1), (3, 2), (3, 3)], "with all of 3");
        assert_eq!(p("..1"), [(0, 0), (0, 1), (0, 2), (0, 3)], "none of 1");
        let s = |text: &str, k: &str| within(&Shape::String, text, &k.to_key());
        assert!(s("\"a..b\"", "a..b") && s("a..b", "apple") && !s("a..b", "b"));
        assert!(key_range(&Shape::U64, "1..2..3").is_err());
    }

    proptest! {
        /// Any string key is found by what is shown for it, alone or beside another.
        #[test]
        fn any_string_round_trips(a in any::<String>(), b in any::<String>()) {
            let shape = Shape::Tuple(vec![Shape::String, Shape::String]);
            let text = key_text(&shape, &json!([a, b]));
            prop_assert_eq!(Key(key_bytes(&shape, &text).unwrap()), (a.as_str(), b.as_str()).to_key());
            prop_assert_eq!(words(&format!("get Page {text}")).unwrap().len(), 3);
            let one = key_text(&Shape::String, &json!(a));
            prop_assert_eq!(key_range(&Shape::String, &one).unwrap(), KeyRange::all().under(&a.to_key().0));
        }

        /// Nothing typed makes it panic.
        #[test]
        fn anything_may_be_typed(line in any::<String>()) {
            let _ = parse(&line);
            for shape in [Shape::U64, Shape::String, Shape::Char, Shape::Json, Shape::Date, Shape::Time(TimeSource::Cluster), Shape::Tuple(vec![Shape::String, Shape::I8])] {
                let _ = key_range(&shape, &line);
            }
        }
    }

    fn fields() -> FieldsDef {
        let field = |n: &str, s: Shape| FieldDef::new(n, s);
        let mut email = field("email", Shape::Option(Box::new(Shape::String)));
        email.export_skip = true;
        let mut hash = field("hash", Shape::String);
        hash.secret = true;
        FieldsDef { fields: vec![field("id", Shape::U64), email, hash, field("by", Shape::Option(Box::new(id("User", Shape::U64)))), field("tags", Shape::Seq(Box::new(Shape::String)))] }
    }

    #[test]
    fn hidden_fields_are_shown_if_asked_for_and_secrets_never() {
        let row = json!({"id": 1, "email": "ann@x", "hash": "argon2..", "by": 7, "tags": ["a"]});
        let text = |show| shown(&fields(), &row, show).iter().map(|s| s.value.to_string()).collect::<Vec<_>>();
        assert_eq!(text(false), ["1", "(hidden)", "(secret)", "7", "[\"a\"]"]);
        assert_eq!(text(true), ["1", "ann@x", "(secret)", "7", "[\"a\"]"]);
        assert_eq!(shown(&fields(), &row, false)[3].names, Some(("User".into(), "7".into())));
        // Nor can they be found by guessing.
        let index = |over: &[&str], by: Option<&str>| IndexInfo { name: "i".into(), unique: false, fields: over.iter().map(|s| s.to_string()).collect(), by: by.map(String::from), key: Shape::String };
        assert!(may_look_up(&fields(), &index(&["id"], None), false));
        assert!(!may_look_up(&fields(), &index(&["id", "email"], None), false) && may_look_up(&fields(), &index(&["email"], None), true));
        assert!(!may_look_up(&fields(), &index(&["hash"], Some("f")), true));
        assert!(!may_look_up(&fields(), &index(&[], Some("f")), true), "the whole row has the secret in it");
        // What is flattened beside a row's own fields is withheld with it.
        let mut flat = FieldsDef { fields: vec![FieldDef::new("id", Shape::U64), FieldDef::new("rest", Shape::Json)] };
        flat.fields[1].flatten = true;
        let row = json!({"id": 1, "phone": "01225"});
        assert_eq!(shown(&flat, &row, false)[1].value.to_string(), "01225");
        flat.fields[1].secret = true;
        assert_eq!(shown(&flat, &row, true)[1].value, ShownValue::Secret);
    }

    #[test]
    fn rows_are_laid_out() {
        let heads = ["id".to_string(), "name".into()];
        let long = "x".repeat(60);
        let t = table(&heads, &[vec!["1".into(), "Ann".into()], vec!["20".into(), "two\nlines".into()], vec!["3".into(), long]]);
        let lines: Vec<&str> = t.lines().collect();
        assert_eq!(lines[0], "id  name");
        assert_eq!(lines[2..4], ["1   Ann", "20  two\\nlines"]);
        assert!(lines[4].ends_with('…') && lines[4].chars().count() == 4 + CELL);
        let row = [Shown { name: "customer".into(), value: ShownValue::Text("1".into()), names: Some(("User".into(), "1".into())) }, Shown { name: "n".into(), value: ShownValue::Hidden, names: None }];
        assert_eq!(one(&row), "customer  1  -> User 1\nn         (hidden)");
        assert_eq!(shape_text(&Shape::Option(Box::new(Shape::Time(TimeSource::Agreed)))), "Option<AgreedTime>");
    }
}
