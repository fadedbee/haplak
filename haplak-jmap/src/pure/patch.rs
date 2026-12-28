//! Patches (RFC 8620 §5.3): an update whose keys are paths into the object, such as
//! `keywords/$seen` or `mailboxIds/M5`.

use super::error::SetError;
use serde_json::{Map, Value};

/// `object` with `update` applied: each key a property, or a path (without its leading `/`)
/// to a part of one, with `null` to take it away.
pub fn apply(object: &mut Map<String, Value>, update: &Map<String, Value>) -> Result<(), SetError> {
    // A whole property, and a path into it, can't both be given.
    for key in update.keys() {
        if let Some((property, _)) = key.split_once('/')
            && update.contains_key(property)
        {
            return Err(SetError::invalid_patch(format!("Both {property} and {key} were given")));
        }
    }
    for (key, value) in update {
        let tokens: Vec<String> = key.split('/').map(|t| t.replace("~1", "/").replace("~0", "~")).collect();
        let (last, path) = tokens.split_last().expect("split gives one at least");
        let mut at = &mut *object;
        for token in path {
            match at.get(token) {
                Some(Value::Object(_)) => {}
                // A property not there yet, as an object.
                Some(Value::Null) | None if path.len() == 1 => drop(at.insert(token.clone(), Value::Object(Map::new()))),
                _ => return Err(SetError::invalid_patch(format!("{key} leads nowhere"))),
            }
            at = at.get_mut(token).and_then(Value::as_object_mut).expect("an object, just checked");
        }
        if value.is_null() && tokens.len() > 1 {
            at.remove(last);
        } else {
            at.insert(last.clone(), value.clone());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn map(v: Value) -> Map<String, Value> {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn paths_into_properties() {
        let mut email = map(json!({"keywords": {"$seen": true}, "mailboxIds": {"M1": true}}));
        apply(&mut email, &map(json!({"keywords/$flagged": true, "keywords/$seen": null, "mailboxIds/M1": null, "mailboxIds/M2": true}))).unwrap();
        assert_eq!(Value::Object(email.clone()), json!({"keywords": {"$flagged": true}, "mailboxIds": {"M2": true}}));
        apply(&mut email, &map(json!({"keywords": {}}))).unwrap();
        assert_eq!(email["keywords"], json!({}));
        apply(&mut email, &map(json!({"a~1b/c": 1}))).unwrap();
        assert_eq!(email["a/b"], json!({"c": 1}));
        assert_eq!(apply(&mut email, &map(json!({"keywords": {}, "keywords/$seen": true}))).unwrap_err().kind, "invalidPatch");
        assert_eq!(apply(&mut email, &map(json!({"size/x/y": 1}))).unwrap_err().kind, "invalidPatch");
    }
}
