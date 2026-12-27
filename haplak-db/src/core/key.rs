//! Order-preserving, self-delimiting key encoding.
//!
//! A key is encoded so that comparing the bytes compares the values: for any two values
//! `a` and `b` of one type, `a.cmp(&b) == a.to_key().cmp(&b.to_key())`. Every encoding is
//! also *prefix-free* (no value's encoding is a prefix of another's of the same type), so
//! a composite key (a tuple) is simply its fields' encodings one after another: it never
//! collides, and it sorts field by field.
//!
//! | Type | Encoding |
//! |---|---|
//! | `u8` to `u128`, `usize` (as `u64`) | big-endian, fixed width |
//! | `i8` to `i128`, `isize` (as `i64`) | big-endian, fixed width, sign bit flipped |
//! | `bool` | one byte, `0` or `1` |
//! | `char` | as `u32` |
//! | `f32`, `f64` | the IEEE bits, made to sort numerically (see [`f64_bits`]) |
//! | `str`, `String` | the UTF-8 bytes with each `00` written `00 FF`, then `00 00` |
//! | `Option<T>` | `00` for `None`; `01` then `T` for `Some` |
//! | `[T]`, `Vec<T>` | each element as `01` then `T`, then `00` |
//! | tuples, `()` | the fields in order (`()` is empty) |
//!
//! The encoding is part of the log's format: keys are written into transactions, so it
//! must never change once released.
//!
//! Pure: no IO, clocks or threads.

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;

/// An encoded key: compare, hash and store it as bytes. Serialised as lower-case hex.
#[derive(Clone, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Key(pub Vec<u8>);

impl Key {
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    /// The key as lower-case hex, as the log shows it.
    pub fn to_hex(&self) -> String {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut s = String::with_capacity(self.0.len() * 2);
        for b in &self.0 {
            s.push(HEX[(b >> 4) as usize] as char);
            s.push(HEX[(b & 15) as usize] as char);
        }
        s
    }

    /// Parses lower- or upper-case hex.
    pub fn from_hex(s: &str) -> Result<Key, String> {
        let digit = |c: u8| match c {
            b'0'..=b'9' => Ok(c - b'0'),
            b'a'..=b'f' => Ok(c - b'a' + 10),
            b'A'..=b'F' => Ok(c - b'A' + 10),
            _ => Err(format!("not a hex digit: {:?}", c as char)),
        };
        let s = s.as_bytes();
        if !s.len().is_multiple_of(2) {
            return Err("odd number of hex digits".into());
        }
        s.chunks(2).map(|p| Ok(digit(p[0])? << 4 | digit(p[1])?)).collect::<Result<_, String>>().map(Key)
    }
}

impl fmt::Debug for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Key({})", self.to_hex())
    }
}

impl Serialize for Key {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_hex())
    }
}

impl<'de> Deserialize<'de> for Key {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Key, D::Error> {
        let s = String::deserialize(d)?;
        Key::from_hex(&s).map_err(serde::de::Error::custom)
    }
}

/// A value that can be part of a key.
pub trait ToKey {
    /// Appends this value's encoding to `out`.
    fn write_key(&self, out: &mut Vec<u8>);

    fn to_key(&self) -> Key {
        let mut out = Vec::new();
        self.write_key(&mut out);
        Key(out)
    }
}

impl<T: ToKey + ?Sized> ToKey for &T {
    fn write_key(&self, out: &mut Vec<u8>) {
        (**self).write_key(out)
    }
}

macro_rules! unsigned {
    ($($t:ty),*) => {$(
        impl ToKey for $t {
            fn write_key(&self, out: &mut Vec<u8>) {
                out.extend_from_slice(&self.to_be_bytes());
            }
        }
    )*};
}
unsigned!(u8, u16, u32, u64, u128);

macro_rules! signed {
    ($($t:ty => $u:ty),*) => {$(
        impl ToKey for $t {
            fn write_key(&self, out: &mut Vec<u8>) {
                // Flipping the sign bit puts negative numbers below positive ones.
                out.extend_from_slice(&((*self as $u) ^ (1 << (<$u>::BITS - 1))).to_be_bytes());
            }
        }
    )*};
}
signed!(i8 => u8, i16 => u16, i32 => u32, i64 => u64, i128 => u128);

/// `usize` is encoded as a `u64`, so keys are the same on every platform.
impl ToKey for usize {
    fn write_key(&self, out: &mut Vec<u8>) {
        (*self as u64).write_key(out)
    }
}

/// `isize` is encoded as an `i64`, so keys are the same on every platform.
impl ToKey for isize {
    fn write_key(&self, out: &mut Vec<u8>) {
        (*self as i64).write_key(out)
    }
}

impl ToKey for bool {
    fn write_key(&self, out: &mut Vec<u8>) {
        out.push(u8::from(*self));
    }
}

impl ToKey for char {
    fn write_key(&self, out: &mut Vec<u8>) {
        u32::from(*self).write_key(out)
    }
}

/// An `f64`'s bits, made to sort numerically as unsigned integers: a positive number has
/// its sign bit set, a negative one has every bit flipped. `-0.0` is taken as `0.0`, and
/// every NaN as one NaN, which sorts above infinity, so equal numbers have equal keys.
pub fn f64_bits(x: f64) -> u64 {
    let x = if x == 0.0 {
        0.0
    } else if x.is_nan() {
        f64::NAN
    } else {
        x
    };
    let bits = x.to_bits();
    if bits >> 63 == 1 { !bits } else { bits | 1 << 63 }
}

/// As [`f64_bits`], for an `f32`.
pub fn f32_bits(x: f32) -> u32 {
    let x = if x == 0.0 {
        0.0
    } else if x.is_nan() {
        f32::NAN
    } else {
        x
    };
    let bits = x.to_bits();
    if bits >> 31 == 1 { !bits } else { bits | 1 << 31 }
}

impl ToKey for f64 {
    fn write_key(&self, out: &mut Vec<u8>) {
        f64_bits(*self).write_key(out)
    }
}

impl ToKey for f32 {
    fn write_key(&self, out: &mut Vec<u8>) {
        f32_bits(*self).write_key(out)
    }
}

impl ToKey for str {
    fn write_key(&self, out: &mut Vec<u8>) {
        // A zero byte inside is `00 FF`, and the end is `00 00`, so the end compares below
        // any byte that could follow, and no string's encoding is a prefix of another's.
        for &b in self.as_bytes() {
            out.push(b);
            if b == 0 {
                out.push(0xFF);
            }
        }
        out.extend_from_slice(&[0, 0]);
    }
}

impl ToKey for String {
    fn write_key(&self, out: &mut Vec<u8>) {
        self.as_str().write_key(out)
    }
}

impl<T: ToKey> ToKey for Option<T> {
    fn write_key(&self, out: &mut Vec<u8>) {
        match self {
            None => out.push(0),
            Some(v) => {
                out.push(1);
                v.write_key(out);
            }
        }
    }
}

impl<T: ToKey> ToKey for [T] {
    fn write_key(&self, out: &mut Vec<u8>) {
        for v in self {
            out.push(1);
            v.write_key(out);
        }
        out.push(0);
    }
}

impl<T: ToKey> ToKey for Vec<T> {
    fn write_key(&self, out: &mut Vec<u8>) {
        self.as_slice().write_key(out)
    }
}

impl ToKey for () {
    fn write_key(&self, _out: &mut Vec<u8>) {}
}

macro_rules! tuple {
    ($($t:ident $i:tt),+) => {
        impl<$($t: ToKey),+> ToKey for ($($t,)+) {
            fn write_key(&self, out: &mut Vec<u8>) {
                $(self.$i.write_key(out);)+
            }
        }
    };
}
tuple!(A 0);
tuple!(A 0, B 1);
tuple!(A 0, B 1, C 2);
tuple!(A 0, B 1, C 2, D 3);
tuple!(A 0, B 1, C 2, D 3, E 4);
tuple!(A 0, B 1, C 2, D 3, E 4, F 5);

/// Decodes a key whose type has `shape` (see [`super::fields`]) into the JSON serde would
/// write for the value: the inverse of [`ToKey`], for tools that only have the encoded key (a
/// removal in the log names its row by key alone). A tuple decodes to an array.
pub fn decode_key(key: &Key, shape: &super::fields::Shape) -> Result<serde_json::Value, String> {
    let mut at = 0;
    let v = decode_one(&key.0, &mut at, shape)?;
    if at != key.0.len() {
        return Err(format!("{} bytes left over decoding key {}", key.0.len() - at, key.to_hex()));
    }
    Ok(v)
}

fn take<'a>(bytes: &'a [u8], at: &mut usize, n: usize) -> Result<&'a [u8], String> {
    let s = bytes.get(*at..*at + n).ok_or("the key ends too soon")?;
    *at += n;
    Ok(s)
}

fn decode_one(bytes: &[u8], at: &mut usize, shape: &super::fields::Shape) -> Result<serde_json::Value, String> {
    use super::fields::Shape as S;
    use serde_json::Value as J;
    macro_rules! be {
        ($t:ty) => {{
            let b = take(bytes, at, std::mem::size_of::<$t>())?;
            <$t>::from_be_bytes(b.try_into().expect("the length taken"))
        }};
    }
    Ok(match shape {
        S::Bool => J::Bool(take(bytes, at, 1)?[0] != 0),
        S::U8 => J::from(be!(u8)),
        S::U16 => J::from(be!(u16)),
        S::U32 => J::from(be!(u32)),
        S::U64 => J::from(be!(u64)),
        S::U128 => serde_json::to_value(be!(u128)).map_err(|e| e.to_string())?,
        S::I8 => J::from((be!(u8) ^ 0x80) as i8),
        S::I16 => J::from((be!(u16) ^ 0x8000) as i16),
        S::I32 => J::from((be!(u32) ^ (1 << 31)) as i32),
        S::I64 => J::from((be!(u64) ^ (1 << 63)) as i64),
        S::I128 => serde_json::to_value((be!(u128) ^ (1 << 127)) as i128).map_err(|e| e.to_string())?,
        S::Char => J::String(char::from_u32(be!(u32)).ok_or("not a char")?.to_string()),
        S::F32 => {
            let b = be!(u32);
            let bits = if b >> 31 == 1 { b ^ (1 << 31) } else { !b };
            serde_json::to_value(f32::from_bits(bits)).map_err(|e| e.to_string())?
        }
        S::F64 => {
            let b = be!(u64);
            let bits = if b >> 63 == 1 { b ^ (1 << 63) } else { !b };
            serde_json::to_value(f64::from_bits(bits)).map_err(|e| e.to_string())?
        }
        S::String => {
            let mut out = Vec::new();
            loop {
                match take(bytes, at, 1)?[0] {
                    0 => match take(bytes, at, 1)?[0] {
                        0 => break,
                        0xFF => out.push(0),
                        other => return Err(format!("bad string escape 00 {other:02x}")),
                    },
                    b => out.push(b),
                }
            }
            J::String(String::from_utf8(out).map_err(|e| e.to_string())?)
        }
        S::Option(inner) => match take(bytes, at, 1)?[0] {
            0 => J::Null,
            1 => decode_one(bytes, at, inner)?,
            other => return Err(format!("bad option tag {other:02x}")),
        },
        S::Seq(inner) => {
            let mut out = Vec::new();
            loop {
                match take(bytes, at, 1)?[0] {
                    0 => break,
                    1 => out.push(decode_one(bytes, at, inner)?),
                    other => return Err(format!("bad sequence tag {other:02x}")),
                }
            }
            J::Array(out)
        }
        S::Tuple(parts) => J::Array(parts.iter().map(|p| decode_one(bytes, at, p)).collect::<Result<_, _>>()?),
        S::Id { key, .. } => decode_one(bytes, at, key)?,
        // A time's key is its milliseconds since 1970, as it is written in JSON.
        S::Time(_) => J::from(be!(u64)),
        // As `Date` writes its key (year, month, day), and as it is written in JSON.
        S::Date => {
            let (y, m, d) = (be!(u16), be!(u8), be!(u8));
            J::String(format!("{y:04}-{m:02}-{d:02}"))
        }
        other => return Err(format!("a key of shape {other:?} can't be decoded")),
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn keys_decode_back_by_shape() {
        use super::super::fields::Shape;
        let k = (String::from("a\0b"), -7i32, Some(2u64), vec![1u8, 2]).to_key();
        let shape = Shape::Tuple(vec![Shape::String, Shape::I32, Shape::Option(Box::new(Shape::U64)), Shape::Seq(Box::new(Shape::U8))]);
        assert_eq!(decode_key(&k, &shape).unwrap(), serde_json::json!(["a\u{0}b", -7, 2, [1, 2]]));
        let k = (1.5f64, 'x', true).to_key();
        assert_eq!(decode_key(&k, &Shape::Tuple(vec![Shape::F64, Shape::Char, Shape::Bool])).unwrap(), serde_json::json!([1.5, "x", true]));
        assert_eq!(decode_key(&(-1.25f32).to_key(), &Shape::F32).unwrap(), serde_json::json!(-1.25));
        let time = Shape::Time(super::super::fields::TimeSource::Agreed);
        assert_eq!(decode_key(&(3u64, 1_798_307_851_992u64).to_key(), &Shape::Tuple(vec![Shape::U64, time])).unwrap(), serde_json::json!([3, 1_798_307_851_992u64]));
        assert_eq!(decode_key(&None::<u8>.to_key(), &Shape::Option(Box::new(Shape::U8))).unwrap(), serde_json::Value::Null);
        assert!(decode_key(&7u32.to_key(), &Shape::U64).is_err(), "the wrong width");
        // A date as it is in JSON, so it deserialises back (as a sum grouped by a day's do).
        let day = crate::core::time::Date::new(2026, 3, 9).unwrap();
        let json = decode_key(&day.to_key(), &Shape::Date).unwrap();
        assert_eq!((json.clone(), serde_json::from_value(json).unwrap()), (serde_json::json!("2026-03-09"), day));
    }

    use super::*;
    use proptest::prelude::*;
    use std::cmp::Ordering;

    /// The order keys must reproduce: the values', with floats compared as `f64_bits`
    /// defines (so `-0.0 == 0.0`, and NaN is one value above infinity).
    fn float_cmp(a: f64, b: f64) -> Ordering {
        f64_bits(a).cmp(&f64_bits(b))
    }

    fn agrees<T: ToKey + Ord>(a: &T, b: &T) -> bool {
        a.cmp(b) == a.to_key().cmp(&b.to_key())
    }

    #[test]
    fn examples_from_the_plan() {
        // native_db's encoding makes these collide; this one keeps them apart.
        assert_ne!(("a", "bc").to_key(), ("ab", "c").to_key());
        assert_ne!(None::<String>.to_key(), Some(String::new()).to_key());
        assert!((-2.0f64).to_key() < (-1.0f64).to_key(), "negative floats sort numerically");
        assert_eq!((-0.0f64).to_key(), 0.0f64.to_key());
        assert!(f64::INFINITY.to_key() < f64::NAN.to_key());
        assert_eq!(f64::NAN.to_key(), (-f64::NAN).to_key(), "one NaN");
        assert!(i64::MIN.to_key() < (-1i64).to_key() && (-1i64).to_key() < 0i64.to_key());
        assert!("ab".to_key() < "abc".to_key() && "a".to_key() < "a\0".to_key());
        assert!(vec![1u8].to_key() < vec![1u8, 0].to_key());
        assert_eq!(7usize.to_key(), 7u64.to_key());
    }

    #[test]
    fn hex_round_trips_and_serialises_as_a_string() {
        let k = ("ann", 7u32).to_key();
        assert_eq!(Key::from_hex(&k.to_hex()), Ok(k.clone()));
        assert_eq!(serde_json::to_string(&k).unwrap(), format!("\"{}\"", k.to_hex()));
        assert_eq!(serde_json::from_str::<Key>("\"0A0b\"").unwrap(), Key(vec![10, 11]));
        assert!(Key::from_hex("abc").is_err() && Key::from_hex("zz").is_err());
    }

    proptest! {
        #[test]
        fn integers_keep_their_order(a: i64, b: i64, c: u32, d: u32, e: i8, f: i8, g: i128, h: i128) {
            prop_assert!(agrees(&a, &b) && agrees(&c, &d) && agrees(&e, &f) && agrees(&g, &h));
        }

        #[test]
        fn floats_keep_their_order(a: f64, b: f64) {
            prop_assert_eq!(float_cmp(a, b), a.to_key().cmp(&b.to_key()));
            if a < b {
                prop_assert!(a.to_key() < b.to_key());
            }
        }

        #[test]
        fn strings_keep_their_order(a in "[a\\x00\\x01b\u{e9}]{0,6}", b in "[a\\x00\\x01b\u{e9}]{0,6}") {
            prop_assert!(agrees(&a, &b));
        }

        #[test]
        fn composite_keys_sort_field_by_field_and_never_collide(
            a in ("[ab\\x00]{0,3}", any::<i16>(), proptest::option::of("[ab\\x00]{0,2}")),
            b in ("[ab\\x00]{0,3}", any::<i16>(), proptest::option::of("[ab\\x00]{0,2}")),
        ) {
            prop_assert!(agrees(&a, &b));
            prop_assert_eq!(a == b, a.to_key() == b.to_key());
        }

        #[test]
        fn sequences_keep_their_order(a in proptest::collection::vec(any::<u8>(), 0..5), b in proptest::collection::vec(any::<u8>(), 0..5),
                                      c in proptest::collection::vec("[a\\x00]{0,2}", 0..3), d in proptest::collection::vec("[a\\x00]{0,2}", 0..3)) {
            prop_assert!(agrees(&a, &b) && agrees(&c, &d));
        }

        #[test]
        fn nested_options_and_tuples(a: (Option<Option<u8>>, bool, char), b: (Option<Option<u8>>, bool, char)) {
            prop_assert!(agrees(&a, &b));
        }
    }
}
