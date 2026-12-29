//! How much of an answer there may be: [`Room`], used up as the answer is made.

use super::error::MethodError;
use serde_json::{Map, Value};

/// What each value costs besides its text, about as much as it takes in memory: a list of a
/// million zeros is two million characters, and far more than that while it is held.
const EACH: u64 = 32;

/// The room left for a request's answer, in bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Room(u64);

impl Room {
    pub fn new(bytes: u64) -> Room {
        Room(bytes)
    }

    /// Takes the room that `value` needs, or says that there isn't enough.
    pub fn take(&mut self, value: &Value) -> Result<(), MethodError> {
        self.less(of(value))
    }

    /// As [`Room::take`], for one property of an object.
    pub fn take_entry(&mut self, key: &str, value: &Value) -> Result<(), MethodError> {
        self.less(entry(key, value))
    }

    /// As [`Room::take`], for an object's inside.
    pub fn take_map(&mut self, map: &Map<String, Value>) -> Result<(), MethodError> {
        self.less(of_map(map))
    }

    /// Takes room for what has been done, and must be answered however long the answer is.
    pub fn take_anyway(&mut self, map: &Map<String, Value>) {
        self.0 = self.0.saturating_sub(of_map(map));
    }

    fn less(&mut self, bytes: u64) -> Result<(), MethodError> {
        self.0 = self.0.checked_sub(bytes).ok_or_else(MethodError::request_too_large)?;
        Ok(())
    }
}

/// A value's size: its text as JSON, and [`EACH`] for it and everything in it.
fn of(value: &Value) -> u64 {
    match value {
        Value::Null | Value::Bool(_) | Value::Number(_) => EACH,
        Value::String(s) => EACH + text(s),
        Value::Array(items) => EACH + items.iter().map(of).sum::<u64>(),
        Value::Object(map) => of_map(map),
    }
}

fn of_map(map: &Map<String, Value>) -> u64 {
    EACH + map.iter().map(|(k, v)| entry(k, v)).sum::<u64>()
}

fn entry(key: &str, value: &Value) -> u64 {
    EACH + text(key) + of(value)
}

/// A string's length once written as JSON.
fn text(s: &str) -> u64 {
    s.bytes()
        .map(|b| match b {
            b'"' | b'\\' | b'\n' | b'\r' | b'\t' | 0x08 | 0x0c => 2,
            0..0x20 => 6,
            _ => 1,
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_size_is_never_less_than_the_json() {
        for v in [json!(null), json!(-1.234_567_890_123_4e-300), json!(u64::MAX), json!("a\u{1}\"\\\r\n\u{8}é"), json!([]), json!([[], {}, [0, 0]]), json!({"a\n": {"b": [1, "c"]}})] {
            assert!(of(&v) >= v.to_string().len() as u64, "{v}");
        }
    }

    #[test]
    fn room_is_used_up() {
        let value = json!("x".repeat(100));
        let mut room = Room::new(2 * of(&value));
        assert_eq!((room.take(&value), room.take(&value)), (Ok(()), Ok(())));
        assert_eq!(room, Room::new(0));
        assert_eq!(room.take(&json!(0)).unwrap_err().kind, "requestTooLarge");
        room.take_anyway(&Map::new());
        assert_eq!(room, Room::new(0));
    }
}
