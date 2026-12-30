//! A rendered template, in LiveView's wire format, and the diff between two
//! renders.
//!
//! A [`Rendered`] interleaves fixed HTML (its statics) with slots (its
//! dynamics): `statics[0] + dynamics[0] + statics[1] + ... + statics[n]`.  A
//! slot is escaped text, a nested `Rendered` (an `:if` branch or a
//! component), or a [`Comprehension`] (a `:for` list).  On the wire:
//!
//! - a `Rendered` is `{"s": [statics...], "0": slot, "1": slot, ...}`;
//! - a `Comprehension` is `{"s": [statics...], "k": {"0": {"0": slot, ...}, ..., "kc": count}}`,
//!   with `"stream": [name, [[id, at, limit]...], [deleted ids...]]` if it's a stream's, whose
//!   entries the browser keeps and the server doesn't;
//! - a stateful component's slot is its number, and the page's `"c"` holds each one's own
//!   `Rendered`, by number (see the component module).
//!
//! Statics sent more than once in a message go once in its `"p"`, and each part then names them
//! by number ([`share_statics`]).
//!
//! The first render is sent whole.  After that, [`diff`] sends only the slots
//! that changed.  A diff without `"s"` is merged into what the client has,
//! and one with `"s"` replaces it, so a part whose statics changed (another
//! `:if` branch, say) is sent whole again.  A list is diffed entry by entry,
//! matched by key, so moved entries are sent as their old index.

use serde_json::{Map, Value, json};
use std::any::Any;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

/// The fixed parts of a template.  Templates compiled by the macro use one
/// `&'static` slice each, so two renders of the same template compare by
/// pointer.
pub type Statics = &'static [&'static str];

#[derive(Debug, Clone, PartialEq)]
pub struct Rendered {
    pub statics: Statics,
    pub dynamics: Vec<Dynamic>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Dynamic {
    /// HTML, already escaped.
    Text(String),
    Nested(Rendered),
    List(Comprehension),
    /// A stateful component, as a template asks for it: the server places it, which puts its
    /// number here.
    Unplaced(Opaque),
    /// A stateful component, by its number in the page.
    Component(u64),
}

impl Default for Rendered {
    fn default() -> Self {
        Rendered::empty()
    }
}

/// Something a render carries for the server, which pure code only passes on.
#[derive(Clone)]
pub struct Opaque(pub Arc<dyn Any + Send + Sync>);

impl std::fmt::Debug for Opaque {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Opaque")
    }
}

impl PartialEq for Opaque {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// A list: one template, rendered once per entry.
#[derive(Debug, Clone, PartialEq)]
pub struct Comprehension {
    pub statics: Statics,
    /// Each entry's slots.
    pub entries: Vec<Vec<Dynamic>>,
    /// Each entry's key (from `:key`), or `None` to match entries by position.
    pub keys: Option<Vec<String>>,
    /// What to do with the entries, if they're a stream's.
    pub stream: Option<StreamPart>,
}

/// A stream's changes since it was last sent. The comprehension's entries are its `inserts`.
#[derive(Debug, Clone, PartialEq)]
pub struct StreamPart {
    pub name: String,
    pub inserts: Vec<StreamInsert>,
    /// The ids of the elements to take away.
    pub deletes: Vec<String>,
    /// Whether to take away every element first.
    pub reset: bool,
    /// Told once this has been sent.
    pub sent: Opaque,
}

/// Where a stream's entry goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamInsert {
    /// Its element's id.
    pub id: String,
    /// Its place: 0 is the start, and -1 the end. An element already there stays in its place.
    pub at: i64,
    /// How many elements to keep: the first `n`, or the last if it's negative.
    pub limit: Option<i64>,
}

impl StreamPart {
    fn is_empty(&self) -> bool {
        self.inserts.is_empty() && self.deletes.is_empty() && !self.reset
    }

    fn to_json(&self) -> Value {
        let inserts: Vec<Value> = self.inserts.iter().map(|i| json!([i.id, i.at, i.limit])).collect();
        // The client resets if there's any fourth part.
        if self.reset { json!([self.name, inserts, self.deletes, true]) } else { json!([self.name, inserts, self.deletes]) }
    }

    /// The entries (by index), in the order the browser would leave them in an empty list.
    fn order(&self) -> Vec<usize> {
        let mut out = Vec::new();
        for (i, insert) in self.inserts.iter().enumerate() {
            place(&mut out, i, insert.at, insert.limit);
        }
        out
    }
}

/// Puts `item` in a stream's list as the client does: at `at`, then dropping those past `limit`.
pub(crate) fn place<T>(list: &mut Vec<T>, item: T, at: i64, limit: Option<i64>) {
    let i = usize::try_from(at).map_or(list.len(), |at| at.min(list.len()));
    list.insert(i, item);
    match limit {
        Some(n) if n < 0 => {
            let extra = list.len().saturating_sub(n.unsigned_abs() as usize);
            list.drain(..extra);
        }
        Some(n) if n > 0 => list.truncate(n as usize),
        _ => {}
    }
}

/// The stateful components of a page, by number, as their HTML is needed.
pub type Components<'a> = &'a dyn Fn(u64) -> Option<&'a Rendered>;

fn same_statics(a: Statics, b: Statics) -> bool {
    std::ptr::eq(a, b) || a == b
}

fn statics_json(s: Statics) -> Value {
    Value::Array(s.iter().map(|p| Value::String((*p).to_string())).collect())
}

impl Rendered {
    pub fn new(statics: Statics, dynamics: Vec<Dynamic>) -> Self {
        debug_assert_eq!(statics.len(), dynamics.len() + 1, "statics must surround the dynamics");
        Rendered { statics, dynamics }
    }

    /// Fixed HTML with no slots.
    pub fn fixed(statics: Statics) -> Self {
        Rendered::new(statics, Vec::new())
    }

    /// No HTML at all: a component's `inner` when its tag has none.
    pub fn empty() -> Self {
        Rendered::fixed(&[""])
    }

    /// The whole tree, as sent on the first render.
    pub fn to_json(&self) -> Value {
        let mut m = Map::new();
        m.insert("s".into(), statics_json(self.statics));
        for (i, d) in self.dynamics.iter().enumerate() {
            m.insert(i.to_string(), d.to_json());
        }
        Value::Object(m)
    }

    /// The HTML, as the first (static) HTTP render sends it.
    pub fn to_html(&self) -> String {
        self.to_html_with(&|_| None)
    }

    /// The HTML, with its stateful components' (one that `components` doesn't have is left out).
    pub fn to_html_with(&self, components: Components) -> String {
        let mut out = String::new();
        self.write_html(components, &mut out);
        out
    }

    fn write_html(&self, components: Components, out: &mut String) {
        write_interleaved(self.statics, &self.dynamics, components, out);
    }

    /// Visits every slot in the tree that isn't a tree or a list itself, saying whether it's
    /// within a stream's entry.
    pub fn each_slot(&mut self, f: &mut impl FnMut(&mut Dynamic, bool)) {
        self.dynamics.iter_mut().for_each(|d| d.each_slot(false, f));
    }

    /// The numbers of the stateful components placed in this tree.
    pub fn components(&self) -> Vec<u64> {
        let mut out = Vec::new();
        self.dynamics.iter().for_each(|d| d.components(&mut out));
        out
    }

    /// Forgets the streams' entries, once they've been sent: gives what each stream is to be
    /// told by.
    pub fn forget_streams(&mut self) -> Vec<Opaque> {
        let mut out = Vec::new();
        self.dynamics.iter_mut().for_each(|d| d.forget_streams(&mut out));
        out
    }
}

fn write_interleaved(statics: Statics, dynamics: &[Dynamic], components: Components, out: &mut String) {
    out.push_str(statics[0]);
    for (i, d) in dynamics.iter().enumerate() {
        d.write_html(components, out);
        out.push_str(statics.get(i + 1).copied().unwrap_or(""));
    }
}

impl Dynamic {
    pub fn to_json(&self) -> Value {
        match self {
            Dynamic::Text(t) => Value::String(t.clone()),
            Dynamic::Nested(r) => r.to_json(),
            Dynamic::List(c) => c.to_json(),
            Dynamic::Component(n) => json!(n),
            // The server places every one before it sends a page.
            Dynamic::Unplaced(_) => json!(""),
        }
    }

    fn write_html(&self, components: Components, out: &mut String) {
        match self {
            Dynamic::Text(t) => out.push_str(t),
            Dynamic::Nested(r) => r.write_html(components, out),
            Dynamic::List(c) => {
                let order = c.stream.as_ref().map_or_else(|| (0..c.entries.len()).collect(), StreamPart::order);
                for i in order {
                    write_interleaved(c.statics, &c.entries[i], components, out);
                }
            }
            Dynamic::Component(n) => {
                if let Some(r) = components(*n) {
                    r.write_html(components, out);
                }
            }
            Dynamic::Unplaced(_) => {}
        }
    }

    fn each_slot(&mut self, streamed: bool, f: &mut impl FnMut(&mut Dynamic, bool)) {
        match self {
            Dynamic::Nested(r) => r.dynamics.iter_mut().for_each(|d| d.each_slot(streamed, f)),
            Dynamic::List(c) => {
                let streamed = streamed || c.stream.is_some();
                c.entries.iter_mut().flatten().for_each(|d| d.each_slot(streamed, f));
            }
            other => f(other, streamed),
        }
    }

    fn components(&self, out: &mut Vec<u64>) {
        match self {
            Dynamic::Nested(r) => r.dynamics.iter().for_each(|d| d.components(out)),
            Dynamic::List(c) => c.entries.iter().flatten().for_each(|d| d.components(out)),
            Dynamic::Component(n) => out.push(*n),
            Dynamic::Text(_) | Dynamic::Unplaced(_) => {}
        }
    }

    fn forget_streams(&mut self, out: &mut Vec<Opaque>) {
        match self {
            Dynamic::Nested(r) => r.dynamics.iter_mut().for_each(|d| d.forget_streams(out)),
            Dynamic::List(c) => {
                c.entries.iter_mut().flatten().for_each(|d| d.forget_streams(out));
                if let Some(s) = &mut c.stream
                    && !s.is_empty()
                {
                    out.push(s.sent.clone());
                    (s.inserts, s.deletes, s.reset) = (Vec::new(), Vec::new(), false);
                    c.entries = Vec::new();
                }
            }
            Dynamic::Text(_) | Dynamic::Component(_) | Dynamic::Unplaced(_) => {}
        }
    }
}

fn entry_json(entry: &[Dynamic]) -> Value {
    Value::Object(entry.iter().enumerate().map(|(i, d)| (i.to_string(), d.to_json())).collect())
}

impl Comprehension {
    pub fn new(statics: Statics, entries: Vec<Vec<Dynamic>>, keys: Option<Vec<String>>) -> Self {
        if let Some(k) = &keys {
            debug_assert_eq!(k.len(), entries.len(), "one key per entry");
        }
        Comprehension { statics, entries, keys, stream: None }
    }

    /// A stream's new entries, one for each of `part`'s inserts.
    pub fn stream(statics: Statics, entries: Vec<Vec<Dynamic>>, part: StreamPart) -> Self {
        debug_assert_eq!(part.inserts.len(), entries.len(), "one insert per entry");
        Comprehension { statics, entries, keys: None, stream: Some(part) }
    }

    pub fn to_json(&self) -> Value {
        let mut m = json!({"s": statics_json(self.statics), "k": self.entries_json()});
        if let Some(s) = &self.stream {
            m["stream"] = s.to_json();
        }
        m
    }

    fn entries_json(&self) -> Map<String, Value> {
        let mut k: Map<String, Value> = self.entries.iter().enumerate().map(|(i, e)| (i.to_string(), entry_json(e))).collect();
        k.insert("kc".into(), json!(self.entries.len()));
        k
    }

    fn key(&self, i: usize) -> String {
        match &self.keys {
            Some(k) => k[i].clone(),
            None => i.to_string(),
        }
    }
}

/// What to send so a client holding `old` ends up with `new`, or `None` if
/// nothing changed.
pub fn diff(old: &Rendered, new: &Rendered) -> Option<Value> {
    if !same_statics(old.statics, new.statics) || old.dynamics.len() != new.dynamics.len() {
        return Some(new.to_json());
    }
    let m = diff_slots(&old.dynamics, &new.dynamics);
    (!m.is_empty()).then_some(Value::Object(m))
}

/// The changed slots of one template's dynamics, by index.
fn diff_slots(old: &[Dynamic], new: &[Dynamic]) -> Map<String, Value> {
    let mut m = Map::new();
    for (i, (o, n)) in old.iter().zip(new).enumerate() {
        if let Some(d) = diff_dynamic(o, n) {
            m.insert(i.to_string(), d);
        }
    }
    m
}

fn diff_dynamic(old: &Dynamic, new: &Dynamic) -> Option<Value> {
    match (old, new) {
        (Dynamic::Text(a), Dynamic::Text(b)) => (a != b).then(|| Value::String(b.clone())),
        (Dynamic::Nested(a), Dynamic::Nested(b)) => diff(a, b),
        (Dynamic::Component(a), Dynamic::Component(b)) if a == b => None,
        (Dynamic::List(a), Dynamic::List(b)) if same_statics(a.statics, b.statics) => match (&a.stream, &b.stream) {
            (None, None) => diff_list(a, b),
            // What's new, as the browser has the rest.
            (Some(x), Some(y)) if x.name == y.name => (!y.is_empty()).then(|| json!({"k": b.entries_json(), "stream": y.to_json()})),
            _ => Some(new.to_json()),
        },
        _ => Some(new.to_json()),
    }
}

/// A keyed list diff: for each new position, nothing (same entry, same
/// place, unchanged), the old index (moved, unchanged), `[old index, diff]`
/// (moved and changed), a diff (same place, changed), or the whole entry
/// (new).  `kc` is the new length; entries past it are dropped.
fn diff_list(old: &Comprehension, new: &Comprehension) -> Option<Value> {
    // The client moves entries by old index, so keys must be unique on both
    // sides; otherwise the list is sent whole.
    let unique = |c: &Comprehension| {
        let mut seen = std::collections::HashSet::new();
        (0..c.entries.len()).all(|i| seen.insert(c.key(i)))
    };
    if !unique(old) || !unique(new) {
        return Some(new.to_json());
    }
    let positions: std::collections::HashMap<String, usize> = (0..old.entries.len()).map(|i| (old.key(i), i)).collect();
    let mut k = Map::new();
    for (i, entry) in new.entries.iter().enumerate() {
        match positions.get(&new.key(i)) {
            Some(&j) if old.entries[j].len() == entry.len() => {
                let d = diff_slots(&old.entries[j], entry);
                match (j == i, d.is_empty()) {
                    (true, true) => {}
                    (true, false) => {
                        k.insert(i.to_string(), Value::Object(d));
                    }
                    (false, true) => {
                        k.insert(i.to_string(), json!(j));
                    }
                    (false, false) => {
                        k.insert(i.to_string(), json!([j, Value::Object(d)]));
                    }
                }
            }
            _ => {
                k.insert(i.to_string(), entry_json(entry));
            }
        }
    }
    if k.is_empty() && old.entries.len() == new.entries.len() {
        return None;
    }
    k.insert("kc".into(), json!(new.entries.len()));
    Some(json!({"k": k}))
}

/// Puts the statics that `message` (a render, a diff, or one component's) holds more than once in
/// its `"p"`, each part then naming them by number: a list whose entries each hold a branch
/// repeats that branch's. Its own statics stay, as a component's may not be a number.
pub fn share_statics(message: &mut Value) {
    fn count(v: &Value, root: bool, seen: &mut HashMap<String, usize>) {
        match v {
            Value::Object(m) => {
                if !root && let Some(s @ Value::Array(_)) = m.get("s") {
                    *seen.entry(s.to_string()).or_default() += 1;
                }
                m.iter().filter(|(k, _)| !matches!(k.as_str(), "s" | "stream")).for_each(|(_, v)| count(v, false, seen));
            }
            Value::Array(a) => a.iter().for_each(|v| count(v, false, seen)),
            _ => {}
        }
    }
    fn share(v: &mut Value, root: bool, numbers: &HashMap<String, usize>, shared: &mut BTreeMap<usize, Value>) {
        match v {
            Value::Object(m) => {
                if !root
                    && let Some(s @ Value::Array(_)) = m.get_mut("s")
                    && let Some(n) = numbers.get(&s.to_string())
                {
                    let statics = std::mem::replace(s, json!(n));
                    shared.entry(*n).or_insert(statics);
                }
                m.iter_mut().filter(|(k, _)| !matches!(k.as_str(), "s" | "stream")).for_each(|(_, v)| share(v, false, numbers, shared));
            }
            Value::Array(a) => a.iter_mut().for_each(|v| share(v, false, numbers, shared)),
            _ => {}
        }
    }
    let mut seen = HashMap::new();
    count(message, true, &mut seen);
    let mut repeated: Vec<String> = seen.into_iter().filter(|(_, n)| *n > 1).map(|(s, _)| s).collect();
    if repeated.is_empty() {
        return;
    }
    // In an order of their own, so that the same page is always the same message.
    repeated.sort_unstable();
    let numbers = repeated.into_iter().enumerate().map(|(i, s)| (s, i)).collect();
    let mut shared = BTreeMap::new();
    share(message, true, &numbers, &mut shared);
    message["p"] = Value::Object(shared.into_iter().map(|(n, s)| (n.to_string(), s)).collect());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pure::client::ClientTree;

    const PAGE: Statics = &["<h1>", "</h1><ul>", "</ul>", ""];
    const ROW: Statics = &["<li>", ": ", "</li>"];
    const BOLD: Statics = &["<b>", "</b>"];

    fn t(s: &str) -> Dynamic {
        Dynamic::Text(s.to_string())
    }

    fn page(title: &str, rows: &[(&str, &str)], keyed: bool, note: Option<&str>) -> Rendered {
        let entries = rows.iter().map(|(k, v)| vec![t(k), t(v)]).collect();
        let keys = keyed.then(|| rows.iter().map(|(k, _)| k.to_string()).collect());
        let note = match note {
            Some(n) => Dynamic::Nested(Rendered::new(BOLD, vec![t(n)])),
            None => t(""),
        };
        Rendered::new(PAGE, vec![t(title), Dynamic::List(Comprehension::new(ROW, entries, keys)), note])
    }

    /// Every diff, applied as the JavaScript client applies it, gives the
    /// same HTML as rendering the new tree.
    fn check_sequence(renders: &[Rendered]) -> Vec<Option<Value>> {
        let mut client = ClientTree::new(renders[0].to_json());
        assert_eq!(client.to_html(), renders[0].to_html());
        let mut diffs = Vec::new();
        for w in renders.windows(2) {
            let d = diff(&w[0], &w[1]);
            if let Some(d) = &d {
                client.merge(d.clone());
            }
            assert_eq!(client.to_html(), w[1].to_html(), "after {d:?}");
            diffs.push(d);
        }
        diffs
    }

    #[test]
    fn the_first_render_is_whole_and_in_the_wire_format() {
        let r = page("Fruit", &[("a", "apple")], true, None);
        assert_eq!(
            r.to_json(),
            json!({"s": ["<h1>", "</h1><ul>", "</ul>", ""], "0": "Fruit", "1": {"s": ["<li>", ": ", "</li>"], "k": {"0": {"0": "a", "1": "apple"}, "kc": 1}}, "2": ""})
        );
        assert_eq!(r.to_html(), "<h1>Fruit</h1><ul><li>a: apple</li></ul>");
    }

    #[test]
    fn only_changed_slots_are_sent() {
        let a = page("Fruit", &[("a", "apple"), ("b", "banana")], true, None);
        let b = page("Fruits", &[("a", "apple"), ("b", "banana")], true, None);
        let diffs = check_sequence(&[a.clone(), b, a.clone()]);
        assert_eq!(diffs[0], Some(json!({"0": "Fruits"})));
        assert_eq!(diff(&a, &a.clone()), None);
    }

    #[test]
    fn keyed_entries_that_move_are_sent_as_their_old_index() {
        let a = page("F", &[("a", "apple"), ("b", "banana"), ("c", "cherry")], true, None);
        let b = page("F", &[("c", "cherry"), ("a", "apricot"), ("d", "date")], true, None);
        let diffs = check_sequence(&[a, b]);
        assert_eq!(diffs[0], Some(json!({"1": {"k": {"0": 2, "1": [0, {"1": "apricot"}], "2": {"0": "d", "1": "date"}, "kc": 3}}})));
    }

    #[test]
    fn lists_without_keys_match_by_position_and_can_shrink() {
        let a = page("F", &[("a", "apple"), ("b", "banana")], false, None);
        let b = page("F", &[("a", "avocado")], false, None);
        let c = page("F", &[], false, None);
        let d = page("F", &[("x", "xigua"), ("y", "yuzu")], false, None);
        let diffs = check_sequence(&[a, b, c, d]);
        assert_eq!(diffs[0], Some(json!({"1": {"k": {"0": {"1": "avocado"}, "kc": 1}}})));
        assert_eq!(diffs[1], Some(json!({"1": {"k": {"kc": 0}}})));
    }

    #[test]
    fn a_changed_branch_is_sent_whole_and_an_unchanged_one_by_its_slots() {
        let a = page("F", &[], true, None);
        let b = page("F", &[], true, Some("new"));
        let c = page("F", &[], true, Some("newer"));
        let diffs = check_sequence(&[a.clone(), b, c, a]);
        assert_eq!(diffs[0], Some(json!({"2": {"s": ["<b>", "</b>"], "0": "new"}})));
        assert_eq!(diffs[1], Some(json!({"2": {"0": "newer"}})));
        assert_eq!(diffs[2], Some(json!({"2": ""})));
    }

    #[test]
    fn another_template_is_sent_whole() {
        const OTHER: Statics = &["<p>", "</p>"];
        let a = page("F", &[], true, None);
        let b = Rendered::new(OTHER, vec![t("x")]);
        assert_eq!(check_sequence(&[a, b])[0], Some(json!({"s": ["<p>", "</p>"], "0": "x"})));
    }

    #[test]
    fn lists_nest() {
        const OUTER: Statics = &["<div>", "</div>"];
        const ITEM: Statics = &["<section>", "<ul>", "</ul></section>"];
        let make = |groups: &[(&str, &[(&str, &str)])]| {
            let entries = groups
                .iter()
                .map(|(name, rows)| {
                    let inner = rows.iter().map(|(k, v)| vec![t(k), t(v)]).collect();
                    let keys = Some(rows.iter().map(|(k, _)| k.to_string()).collect());
                    vec![t(name), Dynamic::List(Comprehension::new(ROW, inner, keys))]
                })
                .collect();
            let keys = Some(groups.iter().map(|(n, _)| n.to_string()).collect());
            Rendered::new(OUTER, vec![Dynamic::List(Comprehension::new(ITEM, entries, keys))])
        };
        let a = make(&[("x", &[("1", "one")]), ("y", &[("2", "two")])]);
        let b = make(&[("y", &[("2", "two"), ("3", "three")]), ("x", &[("1", "uno")])]);
        check_sequence(&[a.clone(), b, a]);
    }

    fn stream(inserts: &[(&str, i64, Option<i64>)], deletes: &[&str], reset: bool) -> Dynamic {
        let part = StreamPart {
            name: "s".into(),
            inserts: inserts.iter().map(|(id, at, limit)| StreamInsert { id: id.to_string(), at: *at, limit: *limit }).collect(),
            deletes: deletes.iter().map(|d| d.to_string()).collect(),
            reset,
            sent: Opaque(Arc::new(())),
        };
        Dynamic::List(Comprehension::stream(ROW, inserts.iter().map(|(id, at, _)| vec![t(id), t(&at.to_string())]).collect(), part))
    }

    #[test]
    fn a_stream_s_entries_are_sent_and_then_forgotten() {
        let page = |s| Rendered::new(BOLD, vec![s]);
        let mut now = page(stream(&[("a", -1, None), ("b", 0, None)], &[], false));
        assert_eq!(now.to_html(), "<b><li>b: 0</li><li>a: -1</li></b>");
        let mut client = ClientTree::new(now.to_json());
        assert_eq!(client.to_html(), now.to_html());
        assert_eq!(now.forget_streams().len(), 1);
        assert_eq!(diff(&now, &page(stream(&[], &[], false))), None, "nothing new");
        for (next, sent, html) in [
            (stream(&[("c", -1, Some(-2))], &[], false), json!([["c", -1, -2]]), "<li>a: -1</li><li>c: -1</li>"),
            (stream(&[("a", 0, None)], &["c"], false), json!([["a", 0, null]]), "<li>a: 0</li>"),
            (stream(&[("d", -1, None)], &[], true), json!([["d", -1, null]]), "<li>d: -1</li>"),
        ] {
            let mut next = page(next);
            let d = diff(&now, &next).expect("a change");
            assert_eq!(d["0"]["stream"][1], sent);
            client.merge(d);
            assert_eq!(client.to_html(), format!("<b>{html}</b>"));
            next.forget_streams();
            now = next;
        }
    }

    #[test]
    fn components_are_sent_apart_from_the_page() {
        let inner = Rendered::new(BOLD, vec![t("in")]);
        let page = Rendered::new(BOLD, vec![Dynamic::Component(3)]);
        assert_eq!(page.to_html_with(&|n| (n == 3).then_some(&inner)), "<b><b>in</b></b>");
        assert_eq!(page.components(), [3]);
        let mut first = page.to_json();
        first["c"] = json!({"3": inner.to_json()});
        let mut client = ClientTree::new(first);
        client.merge(json!({"c": {"3": {"0": "changed"}}}));
        assert_eq!(client.to_html(), "<b><b>changed</b></b>");
        assert_eq!(client.component_with("changed"), Some(3));
        client.merge(json!({"0": "gone"}));
        assert_eq!(client.unseen(), [3]);
        client.forget(&[3]);
        assert!(client.unseen().is_empty());
    }

    #[test]
    fn statics_sent_more_than_once_are_shared() {
        let bold = |s: &str| Dynamic::Nested(Rendered::new(BOLD, vec![t(s)]));
        let list = Comprehension::new(ROW, vec![vec![t("1"), bold("x")], vec![t("2"), bold("y")]], None);
        let page = Rendered::new(BOLD, vec![Dynamic::List(list)]);
        let mut sent = page.to_json();
        share_statics(&mut sent);
        assert_eq!(sent["p"], json!({"0": BOLD}));
        assert_eq!((&sent["s"], &sent["0"]["s"], &sent["0"]["k"]["1"]["1"]), (&json!(BOLD), &json!(ROW), &json!({"s": 0, "0": "y"})), "its own stay, as do those sent once");
        assert_eq!(ClientTree::new(sent).to_html(), page.to_html());
        let mut once = Rendered::new(BOLD, vec![bold("x")]).to_json();
        share_statics(&mut once);
        assert_eq!(once.get("p"), None);
    }
}
