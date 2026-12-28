//! [`Ref<M>`]: a reference the database checks (a foreign key, in SQL terms). On every node
//! it always names a row of `M` that exists, so [`crate::Tx::follow`] gives the row itself,
//! not an `Option`.
//!
//! A field of type `Ref<M>` is checked with no attribute, wherever it is in the row: at the
//! top level, in an `Option`, or in a struct inside a `Vec` (marked
//! [`#[haplak_db::embedded]`](crate::embedded)). Each one is indexed, under its path (`customer`,
//! `lines.product`), so the rows naming a row are found without a scan:
//!
//! - removing a row a `Ref` names is refused ([`crate::Error::Referenced`]);
//! - a top-level `Option<Ref<M>>` is set to `None` instead (in the same transaction);
//! - a top-level reference marked `#[reference(on_delete = "cascade")]` has its own row removed
//!   with the row it names (a comment's replies, say), and so on from there;
//! - every node refuses a transaction that would leave a `Ref` naming a row that doesn't
//!   exist ([`crate::Error::ForeignKeyViolation`]).
//!
//! ```
//! # use haplak_db::{Model, Ref};
//! # use serde::{Deserialize, Serialize};
//! #[haplak_db::model(table_id = 1, version = 1)]
//! #[derive(Serialize, Deserialize, Clone, Debug)]
//! pub struct Product {
//!     #[primary_key]
//!     pub code: String,
//! }
//!
//! #[haplak_db::model(table_id = 2, version = 1)]
//! #[derive(Serialize, Deserialize, Clone, Debug)]
//! pub struct Basket {
//!     #[primary_key]
//!     pub id: u64,
//!     pub lines: Vec<Line>,
//! }
//!
//! #[haplak_db::embedded]
//! #[derive(Serialize, Deserialize, Clone, Debug)]
//! pub struct Line {
//!     pub product: Ref<Product>,
//!     pub quantity: u32,
//! }
//!
//! fn first(tx: &mut haplak_db::Tx<'_>, basket: &Basket) -> Result<Product, haplak_db::Error> {
//!     tx.follow(&basket.lines[0].product)       // a Product: the database promises it
//! }
//!
//! fn holding(tx: &mut haplak_db::Tx<'_>, product: &Product) -> Result<Vec<Basket>, haplak_db::Error> {
//!     tx.belonging_to::<Basket>(product)           // through `lines.product`, found from the types
//! }
//!
//! assert_eq!(Basket::references()[0].index, "lines.product");
//! ```
//!
//! There is no `Ref::new(key)`: a key from outside (a URL, a form) becomes a `Ref` only once
//! its row has been read, with `tx.get` then [`Ref::of`]. So this doesn't compile:
//!
//! ```compile_fail
//! # use haplak_db::Ref;
//! # use serde::{Deserialize, Serialize};
//! # #[haplak_db::model(table_id = 1, version = 1)]
//! # #[derive(Serialize, Deserialize, Clone, Debug)]
//! # pub struct Product { #[primary_key] pub code: String }
//! let r: Ref<Product> = Ref::new("brown-betty-4".to_string());
//! ```
//!
//! Nor does following one to another table:
//!
//! ```compile_fail
//! # use haplak_db::Ref;
//! # use serde::{Deserialize, Serialize};
//! # #[haplak_db::model(table_id = 1, version = 1)]
//! # #[derive(Serialize, Deserialize, Clone, Debug)]
//! # pub struct Product { #[primary_key] pub code: String }
//! # #[haplak_db::model(table_id = 2, version = 1)]
//! # #[derive(Serialize, Deserialize, Clone, Debug)]
//! # pub struct Basket { #[primary_key] pub id: String }
//! fn wrong(tx: &mut haplak_db::Tx<'_>, product: &Ref<Product>) -> Result<Option<Basket>, haplak_db::Error> {
//!     tx.get::<Basket, _>(product)
//! }
//! ```
//!
//! `#[reference(on_delete = "set_null")]` needs a reference that can be none:
//!
//! ```compile_fail
//! # use haplak_db::Ref;
//! # use serde::{Deserialize, Serialize};
//! # #[haplak_db::model(table_id = 1, version = 1)]
//! # #[derive(Serialize, Deserialize, Clone, Debug)]
//! # pub struct User { #[primary_key] pub username: String }
//! #[haplak_db::model(table_id = 3, version = 1)]
//! #[derive(Serialize, Deserialize, Clone, Debug)]
//! pub struct Order {
//!     #[primary_key]
//!     pub id: u64,
//!     #[reference(on_delete = "set_null")]
//!     pub customer: Ref<User>,
//! }
//! ```
//!
//! And `#[reference]` is refused on an `Id`, which is never checked:
//!
//! ```compile_fail
//! # use haplak_db::Id;
//! # use serde::{Deserialize, Serialize};
//! # #[haplak_db::model(table_id = 1, version = 1)]
//! # #[derive(Serialize, Deserialize, Clone, Debug)]
//! # pub struct User { #[primary_key] pub username: String }
//! #[haplak_db::model(table_id = 3, version = 1)]
//! #[derive(Serialize, Deserialize, Clone, Debug)]
//! pub struct Order {
//!     #[primary_key]
//!     pub id: u64,
//!     #[reference(on_delete = "restrict")]
//!     pub customer: Option<Id<User>>,
//! }
//! ```
//!
//! The ways out are plain to see in review: [`Ref::key`] (the bare key, to build a URL or
//! look it up somewhere the types don't allow) and [`Ref::id`] (an unchecked [`Id`], to
//! compare with a key from outside). A field that must outlive its row is an `Id<M>`.
//!
//! Pure: no IO, clocks or threads (a thread-local counts the references a row serialises, so
//! a write can tell when one is hidden from the index; see [`counting`]).

use crate::pure::envelope::{IndexKey, TableId};
use crate::pure::fields::{Describe, Shape};
use crate::pure::key::ToKey;
use crate::pure::schema::OnDelete;
use crate::id::Id;
use crate::model::Model;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::borrow::Borrow;
use std::cell::Cell;
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::fmt;
use std::hash::{Hash, Hasher};

/// A checked reference (a foreign key) to a row of model `M`: stored, and indexed, exactly as
/// its key.
pub struct Ref<M: Model> {
    id: Id<M>,
}

impl<M: Model> Ref<M> {
    /// The reference to `row`: the only way to make one.
    pub fn of(row: &M) -> Self {
        Ref { id: Id::of(row) }
    }

    /// As an unchecked reference: to compare with a key from outside, or to keep in a field
    /// that may outlive its row.
    pub fn id(&self) -> &Id<M> {
        &self.id
    }

    pub fn into_id(self) -> Id<M> {
        self.id
    }

    /// The key it holds: for a URL, a log line, or a lookup the types don't allow.
    pub fn key(&self) -> &M::Key {
        self.id.key()
    }

    pub fn into_key(self) -> M::Key {
        self.id.into_key()
    }

    /// A reference that hasn't been checked, for a query to compare a `Ref` field with an
    /// `Id`: never written, so never left naming a row that isn't there.
    pub(crate) fn unchecked(id: Id<M>) -> Self {
        Ref { id }
    }
}

// Written by hand, so that each needs only `M::Key` to have it (derives would need `M` to).

impl<M: Model> Clone for Ref<M>
where
    M::Key: Clone,
{
    fn clone(&self) -> Self {
        Ref { id: self.id.clone() }
    }
}

impl<M: Model> Copy for Ref<M> where M::Key: Copy {}

impl<M: Model> PartialEq for Ref<M>
where
    M::Key: PartialEq,
{
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl<M: Model> Eq for Ref<M> where M::Key: Eq {}

/// `line.product == Id::new(code)`: whether it names the row a key from outside names.
impl<M: Model> PartialEq<Id<M>> for Ref<M>
where
    M::Key: PartialEq,
{
    fn eq(&self, other: &Id<M>) -> bool {
        self.id == *other
    }
}

impl<M: Model> PartialOrd for Ref<M>
where
    M::Key: PartialOrd,
{
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        self.id.partial_cmp(&other.id)
    }
}

impl<M: Model> Ord for Ref<M>
where
    M::Key: Ord,
{
    fn cmp(&self, other: &Self) -> Ordering {
        self.id.cmp(&other.id)
    }
}

impl<M: Model> Hash for Ref<M>
where
    M::Key: Hash,
{
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.id.hash(state)
    }
}

/// A `Ref` is found by an `Id` of the same table: `all_by(OrderIndex::customer, &id)`.
impl<M: Model> Borrow<Id<M>> for Ref<M> {
    fn borrow(&self) -> &Id<M> {
        &self.id
    }
}

/// `Ref<Product>("brown-betty-4")`.
impl<M: Model> fmt::Debug for Ref<M>
where
    M::Key: fmt::Debug,
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Ref<{}>({:?})", M::NAME, self.id.key())
    }
}

/// The key, as it would appear in a URL.
impl<M: Model> fmt::Display for Ref<M>
where
    M::Key: fmt::Display,
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.id.fmt(f)
    }
}

thread_local! {
    /// While [`counting`]: how many `Ref`s have been serialised.
    static SERIALISED: Cell<Option<usize>> = const { Cell::new(None) };
}

/// Runs `f`, and says how many `Ref`s it serialised: a write compares it with the references
/// the row's walk ([`References`]) found, so a `Ref` inside a struct that isn't
/// `#[haplak_db::embedded]` is reported rather than silently left unchecked.
pub(crate) fn counting<R>(f: impl FnOnce() -> R) -> (R, usize) {
    let before = SERIALISED.with(|s| s.replace(Some(0)));
    let out = f();
    let n = SERIALISED.with(|s| s.replace(before)).unwrap_or(0);
    (out, n)
}

impl<M: Model> Serialize for Ref<M>
where
    M::Key: Serialize,
{
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        SERIALISED.with(|c| {
            if let Some(n) = c.get() {
                c.set(Some(n + 1));
            }
        });
        self.id.serialize(s)
    }
}

/// Read back from a stored row. (Deserialising one from elsewhere makes a `Ref` nothing has
/// checked yet; writing it is still refused if its row is missing.)
impl<'de, M: Model> Deserialize<'de> for Ref<M>
where
    M::Key: Deserialize<'de>,
{
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Id::deserialize(d).map(|id| Ref { id })
    }
}

/// Indexed as its key, as an `Id` is.
impl<M: Model> ToKey for Ref<M> {
    fn write_key(&self, out: &mut Vec<u8>) {
        self.id.write_key(out)
    }
}

/// Described as an `Id` is (it's stored the same way): whether a reference is checked is
/// recorded by its index's definition.
impl<M: Model> Describe for Ref<M>
where
    M::Key: Describe,
{
    fn shape() -> Shape {
        Id::<M>::shape()
    }
}

/// A checked reference a model can hold: its index (the path to it), and the model it names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RefDef {
    /// The index holding it, named by its path: `customer`, `lines.product`.
    pub index: String,
    pub model: TableId,
    /// The model's name, for messages.
    pub name: &'static str,
    pub on_delete: OnDelete,
}

/// The checked references a type holds: implemented for [`Ref`], for the containers that can
/// hold one, and by `#[haplak_db::embedded]` for an app's structs. A type that doesn't implement
/// it is taken to hold none (and a write that finds otherwise is refused).
pub trait References {
    /// The references a value of this type can hold, under `path`.
    fn ref_defs(path: &str, out: &mut Vec<RefDef>);
    /// The key of each reference this value holds, as an entry of the index named by its path.
    fn ref_keys(&self, path: &str, out: &mut Vec<IndexKey>);
}

impl<M: Model> References for Ref<M> {
    fn ref_defs(path: &str, out: &mut Vec<RefDef>) {
        out.push(RefDef { index: path.to_string(), model: M::TABLE_ID, name: M::NAME, on_delete: OnDelete::Restrict });
    }

    fn ref_keys(&self, path: &str, out: &mut Vec<IndexKey>) {
        out.push(IndexKey { index: path.to_string(), key: self.to_key() });
    }
}

impl<T: References> References for Option<T> {
    fn ref_defs(path: &str, out: &mut Vec<RefDef>) {
        T::ref_defs(path, out)
    }

    fn ref_keys(&self, path: &str, out: &mut Vec<IndexKey>) {
        if let Some(t) = self {
            t.ref_keys(path, out)
        }
    }
}

impl<T: References + ?Sized> References for Box<T> {
    fn ref_defs(path: &str, out: &mut Vec<RefDef>) {
        T::ref_defs(path, out)
    }

    fn ref_keys(&self, path: &str, out: &mut Vec<IndexKey>) {
        (**self).ref_keys(path, out)
    }
}

/// Sequences: every element's references share one index (a basket's `lines.product`).
macro_rules! sequence {
    ($($t:ident),*) => {$(
        impl<T: References> References for $t<T> {
            fn ref_defs(path: &str, out: &mut Vec<RefDef>) {
                T::ref_defs(path, out)
            }

            fn ref_keys(&self, path: &str, out: &mut Vec<IndexKey>) {
                self.iter().for_each(|t| t.ref_keys(path, out))
            }
        }
    )*};
}
sequence!(Vec, VecDeque, BTreeSet, HashSet);

impl<T: References> References for [T] {
    fn ref_defs(path: &str, out: &mut Vec<RefDef>) {
        T::ref_defs(path, out)
    }

    fn ref_keys(&self, path: &str, out: &mut Vec<IndexKey>) {
        self.iter().for_each(|t| t.ref_keys(path, out))
    }
}

impl<T: References, const N: usize> References for [T; N] {
    fn ref_defs(path: &str, out: &mut Vec<RefDef>) {
        T::ref_defs(path, out)
    }

    fn ref_keys(&self, path: &str, out: &mut Vec<IndexKey>) {
        self.iter().for_each(|t| t.ref_keys(path, out))
    }
}

/// Maps: the values' references (a key that names a row isn't checked).
macro_rules! map {
    ($($t:ident),*) => {$(
        impl<K, V: References> References for $t<K, V> {
            fn ref_defs(path: &str, out: &mut Vec<RefDef>) {
                V::ref_defs(path, out)
            }

            fn ref_keys(&self, path: &str, out: &mut Vec<IndexKey>) {
                self.values().for_each(|v| v.ref_keys(path, out))
            }
        }
    )*};
}
map!(BTreeMap, HashMap);

/// For `#[haplak_db::model]` and `#[haplak_db::embedded]`: a field's references through
/// [`References`], or none for a type that doesn't implement it (autoref specialisation).
#[doc(hidden)]
pub mod probe {
    use super::{RefDef, References};
    use crate::pure::envelope::IndexKey;
    use std::marker::PhantomData;

    pub struct RefProbe<T: ?Sized>(PhantomData<fn() -> Box<T>>);

    impl<T: ?Sized> RefProbe<T> {
        #[allow(clippy::new_without_default)]
        pub fn new() -> Self {
            RefProbe(PhantomData)
        }
    }

    pub trait Refers<T: ?Sized> {
        fn ref_defs(&self, path: &str, out: &mut Vec<RefDef>);
        fn ref_keys(&self, value: &T, path: &str, out: &mut Vec<IndexKey>);
    }
    impl<T: References + ?Sized> Refers<T> for &RefProbe<T> {
        fn ref_defs(&self, path: &str, out: &mut Vec<RefDef>) {
            T::ref_defs(path, out)
        }

        fn ref_keys(&self, value: &T, path: &str, out: &mut Vec<IndexKey>) {
            value.ref_keys(path, out)
        }
    }

    pub trait NoRefs<T: ?Sized> {
        fn ref_defs(&self, path: &str, out: &mut Vec<RefDef>);
        fn ref_keys(&self, value: &T, path: &str, out: &mut Vec<IndexKey>);
    }
    impl<T: ?Sized> NoRefs<T> for RefProbe<T> {
        fn ref_defs(&self, _: &str, _: &mut Vec<RefDef>) {}

        fn ref_keys(&self, _: &T, _: &str, _: &mut Vec<IndexKey>) {}
    }
}

/// The model a `Ref<M>` (or an `Option` of one) names: how `#[reference(..)]` and the key
/// constants find the table a top-level field refers to.
#[doc(hidden)]
#[diagnostic::on_unimplemented(message = "`#[reference(..)]` is for a field of type `Ref<M>` (or `Option<Ref<M>>`), not `{Self}`: an `Id<M>` is never checked")]
pub trait RefTarget {
    type Model: Model;
}

impl<M: Model> RefTarget for Ref<M> {
    type Model = M;
}

/// A row, or a reference to one: what [`crate::Tx::belonging_to`] and
/// [`crate::Database::watch_belonging_to`] find the rows referring to. A page that has only an
/// id from outside (a basket's, from the session) names the row with an [`Id`], unchecked: a
/// row that doesn't exist simply has nothing referring to it.
pub trait Owner {
    type Model: Model;
    #[doc(hidden)]
    fn owner_key(&self) -> crate::Key;
}

impl<M: Model> Owner for M {
    type Model = M;
    fn owner_key(&self) -> crate::Key {
        self.primary_key().to_key()
    }
}

impl<M: Model> Owner for Ref<M> {
    type Model = M;
    fn owner_key(&self) -> crate::Key {
        self.key().to_key()
    }
}

impl<M: Model> Owner for Id<M> {
    type Model = M;
    fn owner_key(&self) -> crate::Key {
        self.key().to_key()
    }
}

/// How [`crate::Tx::follow`] follows each kind of reference: a [`Ref`] to its row, an [`Id`] to
/// its row if it still exists.
pub trait Follow: sealed::Sealed {
    type Model: Model;
    /// What following it gives: `M` for a `Ref`, `Option<M>` for an `Id`.
    type Output;
    #[doc(hidden)]
    fn target(&self) -> &Id<Self::Model>;
    #[doc(hidden)]
    fn found(row: Option<Self::Model>, key: &crate::Key) -> Result<Self::Output, crate::Error>;
}

mod sealed {
    pub trait Sealed {}
    impl<M: crate::Model> Sealed for super::Ref<M> {}
    impl<M: crate::Model> Sealed for crate::Id<M> {}
}

impl<M: Model> Follow for Ref<M> {
    type Model = M;
    type Output = M;

    fn target(&self) -> &Id<M> {
        &self.id
    }

    /// Missing only while its check is still being turned on (its index building), or
    /// through a bug: an error, not a panic.
    fn found(row: Option<M>, key: &crate::Key) -> Result<M, crate::Error> {
        row.ok_or_else(|| crate::Error::Unresolved { model: M::NAME.to_string(), key: format!("{key:?}") })
    }
}

impl<M: Model> Follow for Id<M> {
    type Model = M;
    type Output = Option<M>;

    fn target(&self) -> &Id<M> {
        self
    }

    fn found(row: Option<M>, _: &crate::Key) -> Result<Option<M>, crate::Error> {
        Ok(row)
    }
}
