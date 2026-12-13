//! A rendered template, in LiveView's wire format, and the diff between two
//! renders.
//!
//! A [`Rendered`] interleaves fixed HTML (its statics) with slots (its
//! dynamics): `statics[0] + dynamics[0] + statics[1] + ... + statics[n]`.  A
//! slot is escaped text, a nested `Rendered` (an `:if` branch or a
//! component), or a [`Comprehension`] (a `:for` list).  On the wire:
//!
//! - a `Rendered` is `{"s": [statics...], "0": slot, "1": slot, ...}`;
//! - a `Comprehension` is `{"s": [statics...], "k": {"0": {"0": slot, ...}, ..., "kc": count}}`.
//!
//! The first render is sent whole.  After that, [`diff`] sends only the slots
//! that changed.  A diff without `"s"` is merged into what the client has,
//! and one with `"s"` replaces it, so a part whose statics changed (another
//! `:if` branch, say) is sent whole again.  A list is diffed entry by entry,
//! matched by key, so moved entries are sent as their old index.

use serde_json::{Map, Value, json};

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
}

/// A list: one template, rendered once per entry.
#[derive(Debug, Clone, PartialEq)]
pub struct Comprehension {
    pub statics: Statics,
    /// Each entry's slots.
    pub entries: Vec<Vec<Dynamic>>,
    /// Each entry's key (from `:key`), or `None` to match entries by position.
    pub keys: Option<Vec<String>>,
}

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
        let mut out = String::new();
        self.write_html(&mut out);
        out
    }

    fn write_html(&self, out: &mut String) {
        write_interleaved(self.statics, &self.dynamics, out);
    }
}

fn write_interleaved(statics: Statics, dynamics: &[Dynamic], out: &mut String) {
    out.push_str(statics[0]);
    for (i, d) in dynamics.iter().enumerate() {
        d.write_html(out);
        out.push_str(statics.get(i + 1).copied().unwrap_or(""));
    }
}

impl Dynamic {
    pub fn to_json(&self) -> Value {
        match self {
            Dynamic::Text(t) => Value::String(t.clone()),
            Dynamic::Nested(r) => r.to_json(),
            Dynamic::List(c) => c.to_json(),
        }
    }

    fn write_html(&self, out: &mut String) {
        match self {
            Dynamic::Text(t) => out.push_str(t),
            Dynamic::Nested(r) => r.write_html(out),
            Dynamic::List(c) => {
                for e in &c.entries {
                    write_interleaved(c.statics, e, out);
                }
            }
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
        Comprehension { statics, entries, keys }
    }

    pub fn to_json(&self) -> Value {
        let mut k: Map<String, Value> = self.entries.iter().enumerate().map(|(i, e)| (i.to_string(), entry_json(e))).collect();
        k.insert("kc".into(), json!(self.entries.len()));
        json!({"s": statics_json(self.statics), "k": k})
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
        (Dynamic::List(a), Dynamic::List(b)) if same_statics(a.statics, b.statics) => diff_list(a, b),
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::client::ClientTree;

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
}
