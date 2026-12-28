//! Flash messages: shown once, by kind (`info` or `error`), and carried
//! across a navigation in a signed token, as LiveView carries them.

use haplak_message::Message;
use serde_json::Value;
use std::collections::BTreeMap;

pub const INFO: &str = "info";
pub const ERROR: &str = "error";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Flash(BTreeMap<String, Message>);

impl Flash {
    pub fn new() -> Self {
        Flash::default()
    }

    pub fn put(&mut self, kind: &str, message: Message) {
        self.0.insert(kind.to_string(), message);
    }

    pub fn get(&self, kind: &str) -> Option<&Message> {
        self.0.get(kind)
    }

    pub fn info(&self) -> Option<&Message> {
        self.get(INFO)
    }

    pub fn error(&self) -> Option<&Message> {
        self.get(ERROR)
    }

    /// Those of other kinds, each with its kind.
    pub fn others(&self) -> impl DoubleEndedIterator<Item = (&str, &Message)> {
        self.0.iter().filter(|(kind, _)| *kind != INFO && *kind != ERROR).map(|(kind, m)| (kind.as_str(), m))
    }

    pub fn clear(&mut self, kind: &str) {
        self.0.remove(kind);
    }

    pub fn clear_all(&mut self) {
        self.0.clear();
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn to_json(&self) -> Value {
        serde_json::to_value(&self.0).unwrap_or_default()
    }

    /// Unknown shapes give an empty flash.
    pub fn from_json(v: &Value) -> Self {
        Flash(serde_json::from_value(v.clone()).unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flash_round_trips() {
        let mut f = Flash::new();
        let saved = Message::new("saved").arg("n", 2);
        f.put(INFO, saved.clone());
        assert_eq!(Flash::from_json(&f.to_json()), f);
        assert_eq!((f.info(), f.error()), (Some(&saved), None));
        assert!(Flash::from_json(&Value::from(3)).is_empty());
        f.clear(INFO);
        assert!(f.is_empty());
    }
}
