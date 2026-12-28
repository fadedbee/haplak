//! Rows as JSON values, for tools (exports, imports and the data console), with 128-bit
//! integers as strings of digits.
//!
//! A `serde_json::Value` holds no integer beyond 64 bits, and many readers of JSON (JavaScript
//! among them) round any beyond 2^53. So a `u128` or an `i128` is always a string here,
//! whatever its size, as its type then never depends on its value. [`from_json`] reads a string
//! or a number, so it also reads exports written before this.
//!
//! (Serde reads no 128-bit integer within a `#[serde(flatten)]` field or a tagged or untagged
//! enum, so a row can't have one there.)
//!
//! Both wrap serde_json's own `Serializer` and `Deserializer`, passing everything else through,
//! at any depth. (A stored row isn't written this way: its JSON is text, which holds any integer.)
//!
//! Pure: no IO, clocks or threads.

use serde::de::{self, DeserializeOwned, DeserializeSeed, Deserializer, EnumAccess, MapAccess, SeqAccess, VariantAccess, Visitor};
use serde::ser::{self, Serializer};
use serde::Serialize;
use serde_json::{Error, Value};
use std::fmt;

/// `value` as serde writes it, but with each `u128` and `i128` as a string.
pub fn to_json<T: Serialize + ?Sized>(value: &T) -> Result<Value, Error> {
    value.serialize(Out(serde_json::value::Serializer))
}

/// The value `json` holds, as serde reads it, but with a `u128` or an `i128` as a string of
/// digits or as a number.
pub fn from_json<T: DeserializeOwned>(json: Value) -> Result<T, Error> {
    T::deserialize(In(&json))
}

/// A serializer, or a part of one (a sequence, say), that writes 128-bit integers as strings.
struct Out<S>(S);

/// A value within another, to be written through [`Out`].
struct Within<'a, T: ?Sized>(&'a T);

impl<T: Serialize + ?Sized> Serialize for Within<'_, T> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(Out(s))
    }
}

macro_rules! pass_out {
    ($($method:ident($t:ty);)*) => {$(
        fn $method(self, v: $t) -> Result<S::Ok, S::Error> {
            self.0.$method(v)
        }
    )*};
}

impl<S: Serializer> Serializer for Out<S> {
    type Ok = S::Ok;
    type Error = S::Error;
    type SerializeSeq = Out<S::SerializeSeq>;
    type SerializeTuple = Out<S::SerializeTuple>;
    type SerializeTupleStruct = Out<S::SerializeTupleStruct>;
    type SerializeTupleVariant = Out<S::SerializeTupleVariant>;
    type SerializeMap = Out<S::SerializeMap>;
    type SerializeStruct = Out<S::SerializeStruct>;
    type SerializeStructVariant = Out<S::SerializeStructVariant>;

    fn serialize_u128(self, v: u128) -> Result<S::Ok, S::Error> {
        self.0.serialize_str(&v.to_string())
    }

    fn serialize_i128(self, v: i128) -> Result<S::Ok, S::Error> {
        self.0.serialize_str(&v.to_string())
    }

    pass_out! {
        serialize_bool(bool);
        serialize_i8(i8);
        serialize_i16(i16);
        serialize_i32(i32);
        serialize_i64(i64);
        serialize_u8(u8);
        serialize_u16(u16);
        serialize_u32(u32);
        serialize_u64(u64);
        serialize_f32(f32);
        serialize_f64(f64);
        serialize_char(char);
        serialize_str(&str);
        serialize_bytes(&[u8]);
        serialize_unit_struct(&'static str);
    }

    fn serialize_none(self) -> Result<S::Ok, S::Error> {
        self.0.serialize_none()
    }

    fn serialize_unit(self) -> Result<S::Ok, S::Error> {
        self.0.serialize_unit()
    }

    fn serialize_some<T: Serialize + ?Sized>(self, v: &T) -> Result<S::Ok, S::Error> {
        self.0.serialize_some(&Within(v))
    }

    fn serialize_unit_variant(self, name: &'static str, i: u32, variant: &'static str) -> Result<S::Ok, S::Error> {
        self.0.serialize_unit_variant(name, i, variant)
    }

    fn serialize_newtype_struct<T: Serialize + ?Sized>(self, name: &'static str, v: &T) -> Result<S::Ok, S::Error> {
        self.0.serialize_newtype_struct(name, &Within(v))
    }

    fn serialize_newtype_variant<T: Serialize + ?Sized>(self, name: &'static str, i: u32, variant: &'static str, v: &T) -> Result<S::Ok, S::Error> {
        self.0.serialize_newtype_variant(name, i, variant, &Within(v))
    }

    fn serialize_seq(self, len: Option<usize>) -> Result<Self::SerializeSeq, S::Error> {
        self.0.serialize_seq(len).map(Out)
    }

    fn serialize_tuple(self, len: usize) -> Result<Self::SerializeTuple, S::Error> {
        self.0.serialize_tuple(len).map(Out)
    }

    fn serialize_tuple_struct(self, name: &'static str, len: usize) -> Result<Self::SerializeTupleStruct, S::Error> {
        self.0.serialize_tuple_struct(name, len).map(Out)
    }

    fn serialize_tuple_variant(self, name: &'static str, i: u32, variant: &'static str, len: usize) -> Result<Self::SerializeTupleVariant, S::Error> {
        self.0.serialize_tuple_variant(name, i, variant, len).map(Out)
    }

    fn serialize_map(self, len: Option<usize>) -> Result<Self::SerializeMap, S::Error> {
        self.0.serialize_map(len).map(Out)
    }

    fn serialize_struct(self, name: &'static str, len: usize) -> Result<Self::SerializeStruct, S::Error> {
        self.0.serialize_struct(name, len).map(Out)
    }

    fn serialize_struct_variant(self, name: &'static str, i: u32, variant: &'static str, len: usize) -> Result<Self::SerializeStructVariant, S::Error> {
        self.0.serialize_struct_variant(name, i, variant, len).map(Out)
    }

    fn is_human_readable(&self) -> bool {
        self.0.is_human_readable()
    }
}

macro_rules! items_out {
    ($($part:ident $method:ident;)*) => {$(
        impl<S: ser::$part> ser::$part for Out<S> {
            type Ok = S::Ok;
            type Error = S::Error;

            fn $method<T: Serialize + ?Sized>(&mut self, v: &T) -> Result<(), S::Error> {
                self.0.$method(&Within(v))
            }

            fn end(self) -> Result<S::Ok, S::Error> {
                self.0.end()
            }
        }
    )*};
}
items_out! {
    SerializeSeq serialize_element;
    SerializeTuple serialize_element;
    SerializeTupleStruct serialize_field;
    SerializeTupleVariant serialize_field;
}

macro_rules! fields_out {
    ($($part:ident)*) => {$(
        impl<S: ser::$part> ser::$part for Out<S> {
            type Ok = S::Ok;
            type Error = S::Error;

            fn serialize_field<T: Serialize + ?Sized>(&mut self, name: &'static str, v: &T) -> Result<(), S::Error> {
                self.0.serialize_field(name, &Within(v))
            }

            fn skip_field(&mut self, name: &'static str) -> Result<(), S::Error> {
                self.0.skip_field(name)
            }

            fn end(self) -> Result<S::Ok, S::Error> {
                self.0.end()
            }
        }
    )*};
}
fields_out!(SerializeStruct SerializeStructVariant);

impl<S: ser::SerializeMap> ser::SerializeMap for Out<S> {
    type Ok = S::Ok;
    type Error = S::Error;

    fn serialize_key<T: Serialize + ?Sized>(&mut self, k: &T) -> Result<(), S::Error> {
        self.0.serialize_key(&Within(k))
    }

    fn serialize_value<T: Serialize + ?Sized>(&mut self, v: &T) -> Result<(), S::Error> {
        self.0.serialize_value(&Within(v))
    }

    fn end(self) -> Result<S::Ok, S::Error> {
        self.0.end()
    }
}

/// A deserializer, or a part of one, or a visitor or seed given to one, that reads 128-bit
/// integers from strings too.
struct In<D>(D);

macro_rules! pass_in {
    ($($method:ident($($arg:ident: $t:ty),*);)*) => {$(
        fn $method<V: Visitor<'de>>(self, $($arg: $t,)* v: V) -> Result<V::Value, D::Error> {
            self.0.$method($($arg,)* In(v))
        }
    )*};
}

impl<'de, D: Deserializer<'de>> Deserializer<'de> for In<D> {
    type Error = D::Error;

    fn deserialize_u128<V: Visitor<'de>>(self, v: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_any(Digits { visitor: v, signed: false })
    }

    fn deserialize_i128<V: Visitor<'de>>(self, v: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_any(Digits { visitor: v, signed: true })
    }

    pass_in! {
        deserialize_any();
        deserialize_bool();
        deserialize_i8();
        deserialize_i16();
        deserialize_i32();
        deserialize_i64();
        deserialize_u8();
        deserialize_u16();
        deserialize_u32();
        deserialize_u64();
        deserialize_f32();
        deserialize_f64();
        deserialize_char();
        deserialize_str();
        deserialize_string();
        deserialize_bytes();
        deserialize_byte_buf();
        deserialize_option();
        deserialize_unit();
        deserialize_seq();
        deserialize_map();
        deserialize_identifier();
        deserialize_ignored_any();
        deserialize_unit_struct(name: &'static str);
        deserialize_newtype_struct(name: &'static str);
        deserialize_tuple(len: usize);
        deserialize_tuple_struct(name: &'static str, len: usize);
        deserialize_struct(name: &'static str, fields: &'static [&'static str]);
        deserialize_enum(name: &'static str, variants: &'static [&'static str]);
    }

    fn is_human_readable(&self) -> bool {
        self.0.is_human_readable()
    }
}

/// The visitor of a 128-bit integer, given a string's digits as well as a number.
struct Digits<V> {
    visitor: V,
    signed: bool,
}

impl<'de, V: Visitor<'de>> Visitor<'de> for Digits<V> {
    type Value = V::Value;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.visitor.expecting(f)
    }

    fn visit_str<E: de::Error>(self, s: &str) -> Result<V::Value, E> {
        let wrong = |_| E::invalid_value(de::Unexpected::Str(s), &if self.signed { "an i128's digits" } else { "a u128's digits" });
        if self.signed { self.visitor.visit_i128(s.parse().map_err(wrong)?) } else { self.visitor.visit_u128(s.parse().map_err(wrong)?) }
    }

    fn visit_u64<E: de::Error>(self, n: u64) -> Result<V::Value, E> {
        self.visitor.visit_u64(n)
    }

    fn visit_i64<E: de::Error>(self, n: i64) -> Result<V::Value, E> {
        self.visitor.visit_i64(n)
    }

    fn visit_f64<E: de::Error>(self, n: f64) -> Result<V::Value, E> {
        self.visitor.visit_f64(n)
    }
}

macro_rules! visit_in {
    ($($method:ident($t:ty);)*) => {$(
        fn $method<E: de::Error>(self, v: $t) -> Result<V::Value, E> {
            self.0.$method(v)
        }
    )*};
}

impl<'de, V: Visitor<'de>> Visitor<'de> for In<V> {
    type Value = V::Value;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.expecting(f)
    }

    visit_in! {
        visit_bool(bool);
        visit_i8(i8);
        visit_i16(i16);
        visit_i32(i32);
        visit_i64(i64);
        visit_i128(i128);
        visit_u8(u8);
        visit_u16(u16);
        visit_u32(u32);
        visit_u64(u64);
        visit_u128(u128);
        visit_f32(f32);
        visit_f64(f64);
        visit_char(char);
        visit_str(&str);
        visit_borrowed_str(&'de str);
        visit_string(String);
        visit_bytes(&[u8]);
        visit_borrowed_bytes(&'de [u8]);
        visit_byte_buf(Vec<u8>);
    }

    fn visit_none<E: de::Error>(self) -> Result<V::Value, E> {
        self.0.visit_none()
    }

    fn visit_unit<E: de::Error>(self) -> Result<V::Value, E> {
        self.0.visit_unit()
    }

    fn visit_some<D: Deserializer<'de>>(self, d: D) -> Result<V::Value, D::Error> {
        self.0.visit_some(In(d))
    }

    fn visit_newtype_struct<D: Deserializer<'de>>(self, d: D) -> Result<V::Value, D::Error> {
        self.0.visit_newtype_struct(In(d))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, a: A) -> Result<V::Value, A::Error> {
        self.0.visit_seq(In(a))
    }

    fn visit_map<A: MapAccess<'de>>(self, a: A) -> Result<V::Value, A::Error> {
        self.0.visit_map(In(a))
    }

    fn visit_enum<A: EnumAccess<'de>>(self, a: A) -> Result<V::Value, A::Error> {
        self.0.visit_enum(In(a))
    }
}

impl<'de, T: DeserializeSeed<'de>> DeserializeSeed<'de> for In<T> {
    type Value = T::Value;

    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<T::Value, D::Error> {
        self.0.deserialize(In(d))
    }
}

impl<'de, A: SeqAccess<'de>> SeqAccess<'de> for In<A> {
    type Error = A::Error;

    fn next_element_seed<T: DeserializeSeed<'de>>(&mut self, seed: T) -> Result<Option<T::Value>, A::Error> {
        self.0.next_element_seed(In(seed))
    }

    fn size_hint(&self) -> Option<usize> {
        self.0.size_hint()
    }
}

impl<'de, A: MapAccess<'de>> MapAccess<'de> for In<A> {
    type Error = A::Error;

    fn next_key_seed<K: DeserializeSeed<'de>>(&mut self, seed: K) -> Result<Option<K::Value>, A::Error> {
        self.0.next_key_seed(In(seed))
    }

    fn next_value_seed<T: DeserializeSeed<'de>>(&mut self, seed: T) -> Result<T::Value, A::Error> {
        self.0.next_value_seed(In(seed))
    }

    fn size_hint(&self) -> Option<usize> {
        self.0.size_hint()
    }
}

impl<'de, A: EnumAccess<'de>> EnumAccess<'de> for In<A> {
    type Error = A::Error;
    type Variant = In<A::Variant>;

    fn variant_seed<T: DeserializeSeed<'de>>(self, seed: T) -> Result<(T::Value, In<A::Variant>), A::Error> {
        let (value, variant) = self.0.variant_seed(In(seed))?;
        Ok((value, In(variant)))
    }
}

impl<'de, A: VariantAccess<'de>> VariantAccess<'de> for In<A> {
    type Error = A::Error;

    fn unit_variant(self) -> Result<(), A::Error> {
        self.0.unit_variant()
    }

    fn newtype_variant_seed<T: DeserializeSeed<'de>>(self, seed: T) -> Result<T::Value, A::Error> {
        self.0.newtype_variant_seed(In(seed))
    }

    fn tuple_variant<V: Visitor<'de>>(self, len: usize, v: V) -> Result<V::Value, A::Error> {
        self.0.tuple_variant(len, In(v))
    }

    fn struct_variant<V: Visitor<'de>>(self, fields: &'static [&'static str], v: V) -> Result<V::Value, A::Error> {
        self.0.struct_variant(fields, In(v))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;
    use serde_json::json;
    use std::collections::BTreeMap;

    #[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
    struct Newtype(u128);

    #[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
    enum Choice {
        Unit,
        One(i128),
        Two(u128, String),
        Named { n: u128 },
    }

    #[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
    struct All {
        u: u128,
        i: i128,
        small: u64,
        text: String,
        float: f64,
        some: Option<u128>,
        none: Option<i128>,
        list: Vec<u128>,
        pair: (i128, bool),
        map: BTreeMap<u128, i128>,
        new: Newtype,
        choices: Vec<Choice>,
        unit: (),
    }

    fn all(u: u128, i: i128) -> All {
        All {
            u,
            i,
            small: u64::MAX,
            text: "12".into(),
            float: 1.5,
            some: Some(u),
            none: None,
            list: vec![0, u],
            pair: (i, true),
            map: [(u, i)].into(),
            new: Newtype(u),
            choices: vec![Choice::Unit, Choice::One(i), Choice::Two(u, "7".into()), Choice::Named { n: u }],
            unit: (),
        }
    }

    #[test]
    fn integers_of_128_bits_are_strings_at_any_depth_and_come_back() {
        for (u, i) in [(0, 0), (7, -7), (u128::from(u64::MAX), i128::from(i64::MIN)), (u128::MAX, i128::MIN), (u128::MAX, i128::MAX)] {
            let row = all(u, i);
            let (us, is) = (u.to_string(), i.to_string());
            let json = to_json(&row).unwrap();
            assert_eq!(
                json,
                json!({
                    "u": us, "i": is, "small": u64::MAX, "text": "12", "float": 1.5, "some": us, "none": null,
                    "list": ["0", us], "pair": [is, true], "map": {us.clone(): is}, "new": us,
                    "choices": ["Unit", {"One": is}, {"Two": [us, "7"]}, {"Named": {"n": us}}], "unit": null,
                })
            );
            // Through text too, as an export's line goes.
            let read: Value = serde_json::from_str(&json.to_string()).unwrap();
            assert_eq!(from_json::<All>(read).unwrap(), row);
        }
    }

    #[test]
    fn numbers_are_read_too_as_older_exports_have_them() {
        assert_eq!(from_json::<u128>(json!(7)).unwrap(), 7);
        assert_eq!(from_json::<i128>(json!(-7)).unwrap(), -7);
        assert_eq!(from_json::<Vec<Option<u128>>>(json!([1, "2", null])).unwrap(), [Some(1), Some(2), None]);
    }

    #[test]
    fn what_is_not_a_128_bit_integer_is_refused() {
        for bad in [json!(""), json!("x"), json!("-1"), json!("1.5"), json!(1.5), json!(-1), json!(true), json!(null), json!("340282366920938463463374607431768211456")] {
            assert!(from_json::<u128>(bad.clone()).is_err(), "{bad}");
        }
        assert!(from_json::<u128>(json!("x")).unwrap_err().to_string().contains("a u128's digits"));
        assert!(from_json::<u64>(json!("x")).is_err());
        // Only 128-bit integers are read from strings.
        assert!(from_json::<u64>(json!("7")).is_err());
    }
}
