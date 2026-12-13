//! Laying a value over a JSON tree at a path: how flags given on the command line override
//! the fields of a config file.

use serde_json::{Map, Value};

/// Sets `path` in `base` to `value`, making any objects missing on the way (or replacing a
/// `null` there with one). An empty path replaces the whole tree.
pub fn overlay(base: &mut Value, path: &[&str], value: Value) {
    let Some((last, parents)) = path.split_last() else {
        *base = value;
        return;
    };
    let mut at = base;
    for key in parents {
        if !at.is_object() {
            *at = Value::Object(Map::new());
        }
        at = at.as_object_mut().expect("an object").entry(key.to_string()).or_insert(Value::Null);
    }
    if !at.is_object() {
        *at = Value::Object(Map::new());
    }
    at.as_object_mut().expect("an object").insert(last.to_string(), value);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn sets_a_field_and_keeps_the_others() {
        let mut v = json!({"node": {"id": 1, "quiet": false}, "http": "127.0.0.1:1"});
        overlay(&mut v, &["node", "quiet"], json!(true));
        assert_eq!(v, json!({"node": {"id": 1, "quiet": true}, "http": "127.0.0.1:1"}));
    }

    #[test]
    fn makes_missing_and_null_objects() {
        let mut v = json!({"node": {"dns": null}});
        overlay(&mut v, &["node", "dns", "zone"], json!("x.example"));
        overlay(&mut v, &["db", "path"], json!("n0.redb"));
        assert_eq!(v, json!({"node": {"dns": {"zone": "x.example"}}, "db": {"path": "n0.redb"}}));
        overlay(&mut v, &[], json!(1));
        assert_eq!(v, json!(1));
    }
}
