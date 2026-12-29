//! Field descriptions: what `#[haplak_db::model]` says about a model's fields, so that tools
//! (haplak-export) can turn rows into typed columns.
//!
//! A [`FieldsDef`] lists a model's fields in declaration order, each with the name serde gives
//! it and its [`Shape`]: a primitive, an `Option`, a sequence, a map, a tuple, a time, a blob,
//! a reference to another model's row ([`Shape::Id`]), or [`Shape::Json`] for anything else (an app's own struct or enum, or a type from
//! another crate). The macro finds each field's shape through [`Describe`], falling back to
//! `Json` for a type that doesn't implement it, so nothing needs annotating.
//!
//! Only a **fingerprint** of the description is recorded with a model's version (in its
//! [`super::schema::ModelDef`]): changing a field's name or shape without a new version is then
//! refused, the same on every node, and tools can check that the code they run describes the
//! version they read. Secondary keys are left out of the fingerprint, so a version that only
//! adds or drops indexes keeps it.
//!
//! Pure: no IO, clocks or threads.

use super::time::{AgreedTime, ClusterTime, Date, ExternalTime};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// A field's shape, as serde writes it.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Shape {
    Bool,
    I8,
    I16,
    I32,
    I64,
    I128,
    U8,
    U16,
    U32,
    U64,
    U128,
    F32,
    F64,
    Char,
    String,
    Option(Box<Shape>),
    /// A `Vec`, a set or an array (a `Vec<u8>` is bytes to tools).
    Seq(Box<Shape>),
    Map(Box<Shape>, Box<Shape>),
    Tuple(Vec<Shape>),
    /// An instant, in milliseconds since 1970, by the clock `TimeSource` says.
    Time(TimeSource),
    /// A calendar date, as `2026-12-24`.
    Date,
    /// A `#[blob]` `Blob`: its commitment and length in the row.
    Blob,
    /// An `Id<M>`: a reference to a row of the model named `model` (its `NAME`), written
    /// as that model's primary key, of shape `key`.
    Id { model: String, key: Box<Shape> },
    /// Anything else, kept as JSON.
    Json,
}

/// Whose clock an instant came from. Part of a model's recorded shape, so a field can't
/// change from one to another without a new model version.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimeSource {
    /// The cluster's clocks ([`ClusterTime`]).
    Cluster,
    /// The time its write was agreed ([`AgreedTime`]).
    Agreed,
    /// Someone else's clock ([`ExternalTime`]).
    External,
}

/// One field of a model.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FieldDef {
    /// The name serde writes (after `rename` and `rename_all`): the column's name.
    pub name: String,
    pub shape: Shape,
    /// The `#[primary_key]` field.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub primary: bool,
    /// `#[primary_key(serial)]`: the key is numbered 1, 2, 3 by the database.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub serial: bool,
    /// The secondary index this field is the key of (`#[index]`), by name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index: Option<String>,
    /// `#[serde(flatten)]`: its fields appear beside the model's own.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub flatten: bool,
    /// Column types chosen with `#[sql(mariadb_type = "..")]` and `#[sql(postgres_type = "..")]`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mariadb_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub postgres_type: Option<String>,
    /// `#[export(skip)]`: left out of exports (personal data, say), but for a backup.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub export_skip: bool,
    /// `#[secret]`: a password's hash, say, which the data console and its page never show,
    /// and which is left out of exports, but for a backup.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub secret: bool,
    /// Its Rust name, where serde's (`name`) differs: what queries call it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rust_name: Option<String>,
}

/// One of a model's indexes, described for tools.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexInfo {
    pub name: String,
    pub unique: bool,
    /// The fields it is over, by the names serde gives them (none: the whole row).
    pub fields: Vec<String>,
    /// The function that makes its keys of them, if one does.
    pub by: Option<String>,
    /// The shape of its keys.
    pub key: Shape,
}

impl IndexInfo {
    /// What the index's recorded definition says it is over: `None` for a field's own. (Not
    /// the function's name, as renaming it changes no key.)
    pub fn over(&self) -> Option<String> {
        match (&self.by, self.fields.as_slice()) {
            (Some(_), []) => Some("by(row)".into()),
            (Some(_), fields) => Some(format!("by({})", fields.join(", "))),
            (None, [_]) => None,
            (None, fields) => Some(fields.join(", ")),
        }
    }
}

impl FieldDef {
    /// What queries call it: its Rust name.
    pub fn query_name(&self) -> &str {
        self.rust_name.as_deref().unwrap_or(&self.name)
    }

    /// Whether exports that aren't backups hold it: neither `#[export(skip)]` nor `#[secret]`.
    pub fn exported(&self) -> bool {
        !(self.export_skip || self.secret)
    }

    pub fn new(name: &str, shape: Shape) -> FieldDef {
        FieldDef { name: name.into(), shape, primary: false, serial: false, index: None, flatten: false, mariadb_type: None, postgres_type: None, export_skip: false, secret: false, rust_name: None }
    }
}

impl Shape {
    fn holds_agreed_time(&self) -> bool {
        match self {
            Shape::Time(TimeSource::Agreed) => true,
            Shape::Option(s) | Shape::Seq(s) => s.holds_agreed_time(),
            Shape::Map(k, v) => k.holds_agreed_time() || v.holds_agreed_time(),
            Shape::Tuple(parts) => parts.iter().any(Shape::holds_agreed_time),
            _ => false,
        }
    }

    /// The models this shape refers to (by name), through `Id`s anywhere inside it.
    pub fn references(&self, out: &mut Vec<String>) {
        match self {
            Shape::Id { model, key } => {
                out.push(model.clone());
                key.references(out);
            }
            Shape::Option(s) | Shape::Seq(s) => s.references(out),
            Shape::Map(k, v) => {
                k.references(out);
                v.references(out);
            }
            Shape::Tuple(parts) => parts.iter().for_each(|p| p.references(out)),
            _ => {}
        }
    }
}

/// A model's fields, in declaration order. Empty: not described (a byte-level model).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FieldsDef {
    pub fields: Vec<FieldDef>,
}

impl FieldsDef {
    pub fn is_empty(&self) -> bool {
        self.fields.is_empty()
    }

    /// The fields that hold an [`AgreedTime`] (somewhere inside them), by name.
    pub fn agreed_times(&self) -> Vec<&str> {
        self.fields.iter().filter(|f| f.shape.holds_agreed_time()).map(|f| f.name.as_str()).collect()
    }

    /// The primary key's field, if the key is one field (see [`FieldsDef::primaries`]).
    pub fn primary(&self) -> Option<&FieldDef> {
        match self.primaries().as_slice() {
            [one] => Some(one),
            _ => None,
        }
    }

    /// The primary key's fields, in order: several for a key of several fields (a basket
    /// line's basket and product), whose key is the tuple of them.
    pub fn primaries(&self) -> Vec<&FieldDef> {
        self.fields.iter().filter(|f| f.primary).collect()
    }

    /// The primary key's shape: its field's, or the tuple of its fields'. `None` if not
    /// described.
    pub fn key_shape(&self) -> Option<Shape> {
        match self.primaries().as_slice() {
            [] => None,
            [one] => Some(one.shape.clone()),
            several => Some(Shape::Tuple(several.iter().map(|f| f.shape.clone()).collect())),
        }
    }

    /// The models these fields refer to (by name, each once, in order of first mention).
    pub fn references(&self) -> Vec<String> {
        let mut all = Vec::new();
        for f in &self.fields {
            f.shape.references(&mut all);
        }
        let mut seen = std::collections::BTreeSet::new();
        all.retain(|m| seen.insert(m.clone()));
        all
    }

    /// The fingerprint recorded with a model's version: the SHA-256 (hex) of the description's
    /// JSON, without secondary keys. `None` for an empty description.
    pub fn fingerprint(&self) -> Option<String> {
        if self.fields.is_empty() {
            return None;
        }
        let mut shape = self.clone();
        // Neither indexes, numbering, secrecy nor Rust names change how a row is stored: a
        // model may gain any of them without a new version.
        for f in &mut shape.fields {
            f.index = None;
            f.serial = false;
            f.secret = false;
            f.rust_name = None;
        }
        let json = serde_json::to_vec(&shape).expect("a description always serialises");
        Some(Sha256::digest(&json).iter().map(|b| format!("{b:02x}")).collect())
    }
}

/// A type whose serde shape is known. `#[haplak_db::model]` uses it for each field's type;
/// a type without it is described as [`Shape::Json`].
pub trait Describe {
    fn shape() -> Shape;
}

macro_rules! describe {
    ($($t:ty => $s:expr),* $(,)?) => {
        $(impl Describe for $t { fn shape() -> Shape { $s } })*
    };
}

describe! {
    bool => Shape::Bool,
    i8 => Shape::I8, i16 => Shape::I16, i32 => Shape::I32, i64 => Shape::I64, i128 => Shape::I128, isize => Shape::I64,
    u8 => Shape::U8, u16 => Shape::U16, u32 => Shape::U32, u64 => Shape::U64, u128 => Shape::U128, usize => Shape::U64,
    f32 => Shape::F32, f64 => Shape::F64,
    char => Shape::Char,
    String => Shape::String, str => Shape::String,
    ClusterTime => Shape::Time(TimeSource::Cluster), AgreedTime => Shape::Time(TimeSource::Agreed),
    ExternalTime => Shape::Time(TimeSource::External),
    Date => Shape::Date,
}

impl<T: Describe + ?Sized> Describe for &T {
    fn shape() -> Shape {
        T::shape()
    }
}
impl<T: Describe + ?Sized> Describe for Box<T> {
    fn shape() -> Shape {
        T::shape()
    }
}
impl<T: Describe + ?Sized> Describe for std::sync::Arc<T> {
    fn shape() -> Shape {
        T::shape()
    }
}
impl<T: Describe> Describe for Option<T> {
    fn shape() -> Shape {
        Shape::Option(Box::new(T::shape()))
    }
}
impl<T: Describe> Describe for Vec<T> {
    fn shape() -> Shape {
        Shape::Seq(Box::new(T::shape()))
    }
}
impl<T: Describe> Describe for std::collections::VecDeque<T> {
    fn shape() -> Shape {
        Shape::Seq(Box::new(T::shape()))
    }
}
impl<T: Describe> Describe for std::collections::BTreeSet<T> {
    fn shape() -> Shape {
        Shape::Seq(Box::new(T::shape()))
    }
}
impl<T: Describe, S> Describe for std::collections::HashSet<T, S> {
    fn shape() -> Shape {
        Shape::Seq(Box::new(T::shape()))
    }
}
impl<T: Describe, const N: usize> Describe for [T; N] {
    fn shape() -> Shape {
        Shape::Tuple(vec![T::shape(); N])
    }
}
impl<K: Describe, V: Describe> Describe for std::collections::BTreeMap<K, V> {
    fn shape() -> Shape {
        Shape::Map(Box::new(K::shape()), Box::new(V::shape()))
    }
}
impl<K: Describe, V: Describe, S> Describe for std::collections::HashMap<K, V, S> {
    fn shape() -> Shape {
        Shape::Map(Box::new(K::shape()), Box::new(V::shape()))
    }
}

macro_rules! describe_tuples {
    ($(($($t:ident),+)),*) => {
        $(impl<$($t: Describe),+> Describe for ($($t,)+) {
            fn shape() -> Shape { Shape::Tuple(vec![$($t::shape()),+]) }
        })*
    };
}
describe_tuples!((A), (A, B), (A, B, C), (A, B, C, D), (A, B, C, D, E), (A, B, C, D, E, F));

/// The macro's fallback for types without [`Describe`] (autoref specialisation): it calls
/// `(&&Probe::<T>::new()).shape()`, which picks [`probe::Described`] when `T: Describe` and
/// [`probe::Undescribed`] (`Json`) otherwise.
#[doc(hidden)]
pub mod probe {
    use super::{Describe, Shape};
    use std::marker::PhantomData;

    pub struct Probe<T: ?Sized>(PhantomData<fn() -> Box<T>>);

    impl<T: ?Sized> Probe<T> {
        #[allow(clippy::new_without_default)]
        pub fn new() -> Self {
            Probe(PhantomData)
        }
    }

    pub trait Described {
        fn shape(&self) -> Shape;
    }
    impl<T: Describe + ?Sized> Described for &Probe<T> {
        fn shape(&self) -> Shape {
            T::shape()
        }
    }

    pub trait Undescribed {
        fn shape(&self) -> Shape;
    }
    impl<T: ?Sized> Undescribed for Probe<T> {
        fn shape(&self) -> Shape {
            Shape::Json
        }
    }
}

#[cfg(test)]
mod tests {
    use super::probe::{Described as _, Probe, Undescribed as _};
    use super::*;

    struct Mine;

    // `&&` is what picks between the two (autoref specialisation), whatever clippy thinks.
    #[allow(clippy::needless_borrow)]
    #[test]
    fn known_types_have_shapes_and_others_are_json() {
        assert_eq!((&&Probe::<u64>::new()).shape(), Shape::U64);
        assert_eq!((&&Probe::<Option<String>>::new()).shape(), Shape::Option(Box::new(Shape::String)));
        assert_eq!((&&Probe::<Vec<u8>>::new()).shape(), Shape::Seq(Box::new(Shape::U8)));
        assert_eq!((&&Probe::<(u32, String)>::new()).shape(), Shape::Tuple(vec![Shape::U32, Shape::String]));
        assert_eq!((&&Probe::<Mine>::new()).shape(), Shape::Json);
        assert_eq!((&&Probe::<Option<AgreedTime>>::new()).shape(), Shape::Option(Box::new(Shape::Time(TimeSource::Agreed))));
        assert_eq!((&&Probe::<Date>::new()).shape(), Shape::Date);
        assert_eq!((&&Probe::<Option<Mine>>::new()).shape(), Shape::Json, "an Option of an undescribed type is JSON too");
    }

    #[test]
    fn the_fingerprint_ignores_secondary_keys_but_not_names_or_shapes() {
        let mut a = FieldsDef { fields: vec![FieldDef::new("id", Shape::U64), FieldDef::new("email", Shape::String)] };
        a.fields[0].primary = true;
        let fp = a.fingerprint().unwrap();
        let mut indexed = a.clone();
        indexed.fields[1].index = Some("email".into());
        assert_eq!(indexed.fingerprint().unwrap(), fp);
        let mut renamed = a.clone();
        renamed.fields[1].name = "mail".into();
        assert_ne!(renamed.fingerprint().unwrap(), fp);
        let mut widened = a.clone();
        widened.fields[0].shape = Shape::I64;
        assert_ne!(widened.fingerprint().unwrap(), fp);
        assert_eq!(FieldsDef::default().fingerprint(), None);
        // A time's source is part of its shape.
        let time = |s| FieldsDef { fields: vec![FieldDef::new("at", Shape::Option(Box::new(Shape::Time(s))))] };
        let (agreed, cluster) = (time(TimeSource::Agreed), time(TimeSource::Cluster));
        assert_ne!(agreed.fingerprint(), cluster.fingerprint());
        assert_eq!((agreed.agreed_times(), cluster.agreed_times()), (vec!["at"], vec![]));
    }
}
