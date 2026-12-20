//! Filling in agreed times ([`super::time::AgreedTime::on_commit`]): finding where a row's
//! pending times are, on the node that writes it, and replacing them with the slot's time,
//! on every node.
//!
//! To find them, the row is encoded twice, with placeholders that differ only in their last
//! digit (or byte), and the two compared. So text of a user's that looks like a placeholder
//! is never mistaken for one.
//!
//! Filling them in is part of the rules every node runs: a place that is out of range, or
//! doesn't hold a placeholder, makes the transaction `Invalid` on every node.
//!
//! Pure: no IO, clocks or threads.

use super::envelope::{Value, Write};
use super::time::PENDING_MS;

/// The placeholder's digits, in a JSON value.
const DIGITS: &[u8; 13] = b"9999999999999";
/// The times of 13 digits: from 2001 to 2286.
const TIMES: std::ops::RangeInclusive<u64> = 1_000_000_000_000..=PENDING_MS;

/// A placeholder's width.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Width {
    /// 13 digits, in JSON text.
    Digits,
    /// Eight big-endian bytes: in a postcard value, or a key.
    Bytes,
}

impl Width {
    pub fn of(value: &Value) -> Width {
        match value {
            Value::Json(_) => Width::Digits,
            Value::Postcard(_) => Width::Bytes,
        }
    }

    fn len(self) -> usize {
        match self {
            Width::Digits => DIGITS.len(),
            Width::Bytes => 8,
        }
    }
}

/// Where `first` and `second` (one thing encoded with each placeholder) have pending times:
/// `pending` of them. `None` if they aren't the same but for their placeholders.
pub(crate) fn places(first: &[u8], second: &[u8], width: Width, pending: usize) -> Option<Vec<u32>> {
    if first.len() != second.len() {
        return None;
    }
    let mut found = Vec::new();
    for end in (0..first.len()).filter(|&i| first[i] != second[i]) {
        let at = (end + 1).checked_sub(width.len())?;
        if !holds(first, at, width) {
            return None;
        }
        found.push(u32::try_from(at).ok()?);
    }
    (found.len() == pending).then_some(found)
}

/// Whether `bytes` holds the placeholder at `at`.
fn holds(bytes: &[u8], at: usize, width: Width) -> bool {
    let placeholder: &[u8] = match width {
        Width::Digits => DIGITS,
        Width::Bytes => &PENDING_MS.to_be_bytes(),
    };
    at.checked_add(width.len()).and_then(|end| bytes.get(at..end)) == Some(placeholder)
}

fn fill(bytes: &mut [u8], at: u32, width: Width, ms: u64) -> Result<(), String> {
    let at = at as usize;
    if !holds(bytes, at, width) {
        return Err(format!("no pending time at {at}"));
    }
    let into = &mut bytes[at..at + width.len()];
    match width {
        Width::Digits => into.copy_from_slice(ms.to_string().as_bytes()),
        Width::Bytes => into.copy_from_slice(&ms.to_be_bytes()),
    }
    Ok(())
}

/// Replaces every pending time in `writes` with `ms`, the time of the slot they landed in.
pub(crate) fn stamp(writes: &mut [Write], ms: u64) -> Result<(), String> {
    for w in writes {
        let Write::Put { value, indexes, stamps, .. } = w else { continue };
        if stamps.is_empty() {
            continue;
        }
        if !TIMES.contains(&ms) {
            return Err(format!("{ms} isn't a time from 2001 to 2286, so it can't be filled in"));
        }
        for &at in &stamps.value {
            match value {
                Value::Json(text) => {
                    // ASCII digits are replaced with ASCII digits, so it is still UTF-8.
                    let mut bytes = std::mem::take(text).into_bytes();
                    let filled = fill(&mut bytes, at, Width::Digits, ms);
                    *text = String::from_utf8(bytes).expect("digits for digits");
                    filled?;
                }
                Value::Postcard(bytes) => fill(bytes, at, Width::Bytes, ms)?,
            }
        }
        for &(entry, at) in &stamps.keys {
            let key = indexes.get_mut(entry as usize).ok_or_else(|| format!("no index entry {entry}"))?;
            fill(&mut key.key.0, at, Width::Bytes, ms)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::envelope::{IndexKey, Stamps};
    use crate::core::key::{Key, ToKey};
    use crate::core::time::PENDING_AGAIN_MS;

    const T: u64 = 1_764_000_000_000;

    fn put(value: Value, indexes: Vec<IndexKey>, stamps: Stamps) -> Write {
        Write::Put { model: 1, key: 1u32.to_key(), value, indexes, model_version: 1, items: vec![], stamps, sums: Default::default() }
    }

    #[test]
    fn places_are_what_differs_and_not_what_looks_alike() {
        let text = |ms: u64| format!(r#"{{"note":"9999999999999","at":{ms},"log":[{ms}]}}"#).into_bytes();
        let found = places(&text(PENDING_MS), &text(PENDING_AGAIN_MS), Width::Digits, 2).unwrap();
        assert_eq!(found, [29, 50]);
        let mut w = [put(Value::Json(String::from_utf8(text(PENDING_MS)).unwrap()), vec![], Stamps { value: found, keys: vec![] })];
        stamp(&mut w, T).unwrap();
        let Write::Put { value: Value::Json(v), .. } = &w[0] else { unreachable!() };
        assert_eq!(v.as_bytes(), text(T), "the note is left alone");
        // Encoded differently the second time, or not as many as were counted.
        assert_eq!(places(b"9999999999999", b"999999999999", Width::Digits, 1), None);
        assert_eq!(places(b"x9999999999999", b"y9999999999998", Width::Digits, 2), None);
        assert_eq!(places(&text(PENDING_MS), &text(PENDING_AGAIN_MS), Width::Digits, 1), None);
    }

    #[test]
    fn bytes_and_keys_are_filled_in_too() {
        let mut bytes = vec![7];
        bytes.extend_from_slice(&PENDING_MS.to_be_bytes());
        let ik = IndexKey { index: "at".into(), key: PENDING_MS.to_key() };
        let mut w = [put(Value::Postcard(bytes), vec![ik], Stamps { value: vec![1], keys: vec![(0, 0)] })];
        stamp(&mut w, T).unwrap();
        let Write::Put { value, indexes, .. } = &w[0] else { unreachable!() };
        assert_eq!(value.bytes(), [&[7][..], &T.to_be_bytes()].concat());
        assert_eq!(indexes[0].key, T.to_key());
    }

    #[test]
    fn a_bad_place_is_an_error_never_a_panic() {
        let json = || Value::Json("{\"at\":9999999999999}".into());
        let of = |value: Vec<u32>, keys: Vec<(u32, u32)>| Stamps { value, keys };
        let index = || vec![IndexKey { index: "at".into(), key: Key(vec![1, 2]) }];
        for stamps in [of(vec![0], vec![]), of(vec![7], vec![]), of(vec![u32::MAX], vec![]), of(vec![], vec![(1, 0)]), of(vec![], vec![(0, 0)]), of(vec![], vec![(0, u32::MAX)]), of(vec![6, 6], vec![])] {
            assert!(stamp(&mut [put(json(), index(), stamps.clone())], T).is_err(), "{stamps:?}");
        }
        assert!(stamp(&mut [put(json(), vec![], of(vec![6], vec![]))], 999).is_err(), "too few digits");
        assert!(stamp(&mut [put(json(), vec![], of(vec![6], vec![]))], T).is_ok());
        // With nothing to fill in, the time doesn't matter.
        assert!(stamp(&mut [put(json(), vec![], Stamps::default())], 999).is_ok());
    }
}
