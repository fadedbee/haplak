//! What the JavaScript client does with renders and diffs, ported from
//! Phoenix LiveView 1.2.0-rc.0's `assets/js/phoenix_live_view/rendered.js`
//! (`mergeDiff`, `mutableMerge`, `mergeKeyed` and `toOutputBuffer`), under
//! LiveView's MIT licence (`static/LICENSE-phoenix_live_view.md`), for the
//! parts haplak-view sends: statics, slots, nested trees, keyed lists, components and
//! streams.  It keeps each stream's elements itself, as the browser's DOM does.  Tests use it to
//! check that every diff, merged as the browser merges it, gives the same HTML as rendering on
//! the server.

use super::rendered::place;
use serde_json::{Map, Value};
use std::collections::BTreeMap;

#[derive(Debug, Clone)]
pub struct ClientTree {
    tree: Value,
    /// Stateful components, by number.
    components: BTreeMap<String, Value>,
    /// Each stream's elements, by its name.
    streams: BTreeMap<String, Vec<Streamed>>,
}

/// One of a stream's elements.
#[derive(Debug, Clone)]
struct Streamed {
    id: String,
    statics: Value,
    slots: Value,
}

impl ClientTree {
    /// The tree from a join reply's `rendered`.
    pub fn new(rendered: Value) -> Self {
        let mut t = ClientTree { tree: Value::Object(Map::new()), components: BTreeMap::new(), streams: BTreeMap::new() };
        t.merge(rendered);
        t
    }

    /// Merges a diff (a join's `rendered`, an event reply's `diff`, or a
    /// pushed `diff`), dropping the title (`t`), events (`e`) and reply (`r`).
    pub fn merge(&mut self, mut diff: Value) {
        let mut components = Value::Null;
        if let Value::Object(m) = &mut diff {
            for k in ["t", "e", "r"] {
                m.remove(k);
            }
            components = m.remove("c").unwrap_or(Value::Null);
        }
        name_statics(&mut diff);
        mutable_merge(&mut self.tree, diff);
        keep_streams(&mut self.tree, &mut self.streams);
        let Value::Object(components) = components else { return };
        for (n, mut c) in components {
            name_statics(&mut c);
            let held = self.components.entry(n).or_insert_with(|| Value::Object(Map::new()));
            mutable_merge(held, c);
            keep_streams(held, &mut self.streams);
        }
    }

    pub fn to_html(&self) -> String {
        let mut out = String::new();
        self.to_buffer(&self.tree, &mut out);
        out
    }

    pub fn json(&self) -> &Value {
        &self.tree
    }

    /// The numbers of the components it holds that aren't on the page: those the client asks the
    /// server about.
    pub fn unseen(&self) -> Vec<u64> {
        let mut seen = Vec::new();
        self.numbers(&self.tree, &mut seen);
        self.components.keys().filter(|n| !seen.contains(n)).filter_map(|n| n.parse().ok()).collect()
    }

    /// The component whose own HTML (not that of one within it) has `text`, by number.
    pub fn component_with(&self, text: &str) -> Option<u64> {
        self.components.iter().find_map(|(n, c)| {
            let mut out = String::new();
            let alone = ClientTree { tree: c.clone(), components: BTreeMap::new(), streams: self.streams.clone() };
            alone.to_buffer(&alone.tree, &mut out);
            out.contains(text).then(|| n.parse().ok()).flatten()
        })
    }

    /// Forgets components that the server says have gone.
    pub fn forget(&mut self, numbers: &[u64]) {
        numbers.iter().for_each(|n| drop(self.components.remove(&n.to_string())));
    }

    fn numbers(&self, v: &Value, seen: &mut Vec<String>) {
        let slots = |m: &Map<String, Value>, seen: &mut Vec<String>| m.iter().filter(|(k, _)| k.parse::<usize>().is_ok()).for_each(|(_, v)| self.numbers(v, seen));
        match v {
            Value::Number(n) => {
                let n = n.to_string();
                if !seen.contains(&n) {
                    let inner = self.components.get(&n);
                    seen.push(n);
                    inner.iter().for_each(|c| self.numbers(c, seen));
                }
            }
            Value::Object(m) => {
                slots(m, seen);
                if let Some(Value::Object(k)) = m.get("k") {
                    k.iter().filter(|(i, _)| *i != "kc").for_each(|(_, e)| self.numbers(e, seen));
                }
                let streamed = m.get("streamed").and_then(Value::as_str).and_then(|name| self.streams.get(name));
                streamed.into_iter().flatten().for_each(|e| self.numbers(&e.slots, seen));
            }
            _ => {}
        }
    }

    fn to_buffer(&self, rendered: &Value, out: &mut String) {
        if let Some(name) = rendered.get("streamed").and_then(Value::as_str) {
            for e in self.streams.get(name).into_iter().flatten() {
                self.write_slots(&strings(&e.statics), &e.slots, out);
            }
            return;
        }
        let statics = strings(&rendered["s"]);
        if let Some(k) = rendered.get("k") {
            for i in 0..k["kc"].as_u64().expect("kc") {
                self.write_slots(&statics, &k[i.to_string()], out);
            }
            return;
        }
        self.write_slots(&statics, rendered, out);
    }

    fn write_slots(&self, statics: &[&str], slots: &Value, out: &mut String) {
        out.push_str(statics[0]);
        for (j, s) in statics.iter().enumerate().skip(1) {
            match &slots[(j - 1).to_string()] {
                Value::String(t) => out.push_str(t),
                // (Left out if it isn't held: a diff without one that it should have fails a comparison
                // of the HTML.)
                Value::Number(n) => {
                    if let Some(c) = self.components.get(&n.to_string()) {
                        self.to_buffer(c, out);
                    }
                }
                v @ Value::Object(_) => self.to_buffer(v, out),
                other => panic!("unexpected slot {other}"),
            }
            out.push_str(s);
        }
    }
}

fn strings(statics: &Value) -> Vec<&str> {
    statics.as_array().expect("statics").iter().map(|s| s.as_str().expect("a static string")).collect()
}

/// Puts the statics a message shares (its `"p"`) where each number names them.
fn name_statics(message: &mut Value) {
    fn name(v: &mut Value, shared: &Value) {
        match v {
            Value::Object(m) => {
                if let Some(s @ Value::Number(_)) = m.get_mut("s") {
                    *s = shared[s.to_string()].clone();
                }
                m.iter_mut().filter(|(k, _)| !matches!(k.as_str(), "s" | "stream")).for_each(|(_, v)| name(v, shared));
            }
            Value::Array(a) => a.iter_mut().for_each(|v| name(v, shared)),
            _ => {}
        }
    }
    if let Some(shared) = message.as_object_mut().and_then(|m| m.remove("p")) {
        name(message, &shared);
    }
}

/// Does what each stream in `v` says to the elements kept for it (`DOMPatch`'s part).
fn keep_streams(v: &mut Value, streams: &mut BTreeMap<String, Vec<Streamed>>) {
    match v {
        Value::Object(m) => {
            m.iter_mut().filter(|(k, _)| !matches!(k.as_str(), "s" | "stream")).for_each(|(_, v)| keep_streams(v, streams));
            let Some(stream) = m.remove("stream") else { return };
            let name = stream[0].as_str().expect("a stream's name").to_string();
            let kept = streams.entry(name.clone()).or_default();
            if stream.get(3).is_some() {
                kept.clear();
            }
            let gone: Vec<&str> = stream[2].as_array().expect("deletes").iter().filter_map(Value::as_str).collect();
            kept.retain(|e| !gone.contains(&e.id.as_str()));
            for (i, insert) in stream[1].as_array().expect("inserts").iter().enumerate() {
                let new = Streamed { id: insert[0].as_str().expect("an id").into(), statics: m["s"].clone(), slots: m["k"][i.to_string()].clone() };
                match kept.iter_mut().find(|e| e.id == new.id) {
                    Some(old) => *old = new,
                    None => place(kept, new, insert[1].as_i64().unwrap_or(-1), insert[2].as_i64()),
                }
            }
            m.insert("k".into(), serde_json::json!({"kc": 0}));
            m.insert("streamed".into(), Value::String(name));
        }
        Value::Array(a) => a.iter_mut().for_each(|v| keep_streams(v, streams)),
        _ => {}
    }
}

fn has_statics(v: &Value) -> bool {
    v.get("s").is_some()
}

fn mutable_merge(target: &mut Value, source: Value) {
    if has_statics(&source) {
        *target = source;
    } else {
        do_mutable_merge(target, source);
    }
}

fn do_mutable_merge(target: &mut Value, source: Value) {
    let Value::Object(src) = source else {
        *target = source;
        return;
    };
    if src.contains_key("k") {
        merge_keyed(target, src);
        return;
    }
    let Value::Object(t) = target else {
        *target = Value::Object(src);
        return;
    };
    for (key, val) in src {
        match t.get_mut(&key) {
            Some(tv) if val.is_object() && !has_statics(&val) && tv.is_object() => do_mutable_merge(tv, val),
            _ => {
                t.insert(key, val);
            }
        }
    }
}

fn merge_keyed(target: &mut Value, mut source: Map<String, Value>) {
    let cloned = target.clone();
    let Value::Object(skeyed) = source.remove("k").unwrap_or(Value::Null) else {
        return;
    };
    let tk = target.as_object_mut().and_then(|t| t.get_mut("k")).and_then(Value::as_object_mut).expect("a keyed diff for a keyed list");
    let old = |i: &Value| -> Value {
        let idx = i.as_u64().expect("an old index").to_string();
        cloned["k"][&idx].clone()
    };
    let count = skeyed.get("kc").and_then(Value::as_u64).expect("kc");
    for (i, entry) in skeyed {
        if i == "kc" {
            continue;
        }
        match entry {
            Value::Array(pair) => {
                let mut moved = old(&pair[0]);
                do_mutable_merge(&mut moved, pair[1].clone());
                tk.insert(i, moved);
            }
            Value::Number(_) => {
                tk.insert(i, old(&entry));
            }
            Value::Object(_) => {
                let slot = tk.entry(i).or_insert_with(|| Value::Object(Map::new()));
                do_mutable_merge(slot, entry);
            }
            other => panic!("unexpected keyed entry {other}"),
        }
    }
    let had = tk.get("kc").and_then(Value::as_u64).unwrap_or(0);
    for i in count..had {
        tk.remove(&i.to_string());
    }
    tk.insert("kc".into(), Value::from(count));
    if let (Some(stream), Some(t)) = (source.remove("stream"), target.as_object_mut()) {
        t.insert("stream".into(), stream);
    }
}
