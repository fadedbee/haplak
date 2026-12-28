//! What the JavaScript client does with renders and diffs, ported from
//! Phoenix LiveView 1.2.0-rc.0's `assets/js/phoenix_live_view/rendered.js`
//! (`mergeDiff`, `mutableMerge`, `mergeKeyed` and `toOutputBuffer`), under
//! LiveView's MIT licence (`static/LICENSE-phoenix_live_view.md`), for the
//! parts haplak-view sends: statics, slots, nested trees and keyed lists.  Tests use it to check that every diff, merged as
//! the browser merges it, gives the same HTML as rendering on the server.

use serde_json::{Map, Value};

#[derive(Debug, Clone)]
pub struct ClientTree(Value);

impl ClientTree {
    /// The tree from a join reply's `rendered`.
    pub fn new(rendered: Value) -> Self {
        let mut t = ClientTree(Value::Object(Map::new()));
        t.merge(rendered);
        t
    }

    /// Merges a diff (a join's `rendered`, an event reply's `diff`, or a
    /// pushed `diff`), dropping the title (`t`), events (`e`) and reply (`r`).
    pub fn merge(&mut self, mut diff: Value) {
        if let Value::Object(m) = &mut diff {
            for k in ["t", "e", "r"] {
                m.remove(k);
            }
        }
        mutable_merge(&mut self.0, diff);
    }

    pub fn to_html(&self) -> String {
        let mut out = String::new();
        to_buffer(&self.0, &mut out);
        out
    }

    pub fn json(&self) -> &Value {
        &self.0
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
}

fn to_buffer(rendered: &Value, out: &mut String) {
    let statics: Vec<&str> = rendered["s"].as_array().expect("statics").iter().map(|s| s.as_str().expect("a static string")).collect();
    if let Some(k) = rendered.get("k") {
        let n = k["kc"].as_u64().expect("kc");
        for i in 0..n {
            let entry = &k[i.to_string()];
            write_slots(&statics, entry, out);
        }
        return;
    }
    write_slots(&statics, rendered, out);
}

fn write_slots(statics: &[&str], slots: &Value, out: &mut String) {
    out.push_str(statics[0]);
    for (j, s) in statics.iter().enumerate().skip(1) {
        match &slots[(j - 1).to_string()] {
            Value::String(t) => out.push_str(t),
            v @ Value::Object(_) => to_buffer(v, out),
            other => panic!("unexpected slot {other}"),
        }
        out.push_str(s);
    }
}
