//! How a [`Row`] is stored as bytes (in redb, one row per primary key).
//!
//! ```text
//! version   u64, big-endian
//! model     u32, big-endian: the model version it was written as
//! encoding  u8: 0 JSON, 1 postcard
//! value     u32 length, big-endian, then the bytes
//! indexes   u16 count, then for each: u16 name length, the name, u32 key length, the key
//! sums      u16 count, then for each: u16 name length, the name, the value (24 bytes: see `Amount::to_bytes`)
//! ```
//!
//! Like the envelope, this is part of the on-disk format, so it must not change without a
//! new database format.
//!
//! Pure: no IO, clocks or threads.

use crate::pure::amount::Amount;
use super::envelope::{IndexKey, Value};
use super::key::Key;
use super::store::Row;
use std::collections::BTreeMap;

pub fn encode(row: &Row) -> Vec<u8> {
    let bytes = row.value.bytes();
    let mut out = Vec::with_capacity(16 + bytes.len() + row.indexes.len() * 24);
    out.extend_from_slice(&row.version.to_be_bytes());
    out.extend_from_slice(&row.model_version.to_be_bytes());
    out.push(match row.value {
        Value::Json(_) => 0,
        Value::Postcard(_) => 1,
    });
    out.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
    out.extend_from_slice(bytes);
    out.extend_from_slice(&(row.indexes.len() as u16).to_be_bytes());
    for ik in &row.indexes {
        out.extend_from_slice(&(ik.index.len() as u16).to_be_bytes());
        out.extend_from_slice(ik.index.as_bytes());
        out.extend_from_slice(&(ik.key.0.len() as u32).to_be_bytes());
        out.extend_from_slice(&ik.key.0);
    }
    out.extend_from_slice(&(row.sums.len() as u16).to_be_bytes());
    for (name, v) in &row.sums {
        out.extend_from_slice(&(name.len() as u16).to_be_bytes());
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(&v.to_bytes());
    }
    out
}

pub fn decode(mut b: &[u8]) -> Result<Row, String> {
    fn take<'a>(b: &mut &'a [u8], n: usize) -> Result<&'a [u8], String> {
        if b.len() < n {
            return Err("row truncated".into());
        }
        let (head, rest) = b.split_at(n);
        *b = rest;
        Ok(head)
    }
    let version = u64::from_be_bytes(take(&mut b, 8)?.try_into().unwrap());
    let model_version = u32::from_be_bytes(take(&mut b, 4)?.try_into().unwrap());
    let encoding = take(&mut b, 1)?[0];
    let len = u32::from_be_bytes(take(&mut b, 4)?.try_into().unwrap()) as usize;
    let bytes = take(&mut b, len)?.to_vec();
    let value = match encoding {
        0 => Value::Json(String::from_utf8(bytes).map_err(|_| "JSON value is not UTF-8")?),
        1 => Value::Postcard(bytes),
        e => return Err(format!("unknown value encoding {e}")),
    };
    let count = u16::from_be_bytes(take(&mut b, 2)?.try_into().unwrap());
    let mut indexes = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let n = u16::from_be_bytes(take(&mut b, 2)?.try_into().unwrap()) as usize;
        let index = String::from_utf8(take(&mut b, n)?.to_vec()).map_err(|_| "index name is not UTF-8")?;
        let n = u32::from_be_bytes(take(&mut b, 4)?.try_into().unwrap()) as usize;
        indexes.push(IndexKey { index, key: Key(take(&mut b, n)?.to_vec()) });
    }
    let count = u16::from_be_bytes(take(&mut b, 2)?.try_into().unwrap());
    let mut sums = BTreeMap::new();
    for _ in 0..count {
        let n = u16::from_be_bytes(take(&mut b, 2)?.try_into().unwrap()) as usize;
        let name = String::from_utf8(take(&mut b, n)?.to_vec()).map_err(|_| "sum name is not UTF-8")?;
        sums.insert(name, Amount::from_bytes(take(&mut b, 24)?).expect("24 bytes"));
    }
    if !b.is_empty() {
        return Err("bytes left over after a row".into());
    }
    Ok(Row { version, model_version, value, indexes, sums })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pure::key::ToKey;

    #[test]
    fn round_trips() {
        for row in [
            Row { version: 0, model_version: 0, value: Value::Json(String::new()), indexes: vec![], sums: BTreeMap::new() },
            Row {
                version: u64::MAX,
                model_version: 7,
                value: Value::Json(r#"{"n":1.0,"s":"é"}"#.into()),
                indexes: vec![IndexKey { index: "email".into(), key: "a@b".to_key() }, IndexKey { index: "t".into(), key: Key(vec![]) }],
                sums: BTreeMap::from([("spent".to_string(), Amount::from(-7)), ("total_pence".to_string(), Amount::from(u128::MAX))]),
            },
            Row { version: 7, model_version: u32::MAX, value: Value::Postcard(vec![0, 255, 1]), indexes: vec![], sums: BTreeMap::from([(String::new(), Amount::from(i128::MIN))]) },
        ] {
            let bytes = encode(&row);
            assert_eq!(decode(&bytes), Ok(row));
            assert!(decode(&bytes[..bytes.len() - 1]).is_err());
        }
        let mut extra = encode(&Row { version: 1, model_version: 1, value: Value::Postcard(vec![]), indexes: vec![], sums: BTreeMap::new() });
        extra.push(0);
        assert!(decode(&extra).is_err());
    }
}
