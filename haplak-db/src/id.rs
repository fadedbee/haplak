//! [`Id<M>`]: a reference to a row of model `M`, typed by the table it names.
//!
//! A key that names another table's row can be an `Id<User>` or an `Id<Product>`, not a bare
//! `String` or `u64`. It's stored exactly as the key it holds, and the compiler refuses to
//! follow it to any other table:
//!
//! ```
//! # use haplak_db::{Id, Model};
//! # use serde::{Deserialize, Serialize};
//! #[haplak_db::model(table_id = 1, version = 1)]
//! #[derive(Serialize, Deserialize, Clone, Debug)]
//! pub struct User {
//!     #[primary_key]
//!     pub username: String,
//! }
//!
//! #[haplak_db::model(table_id = 2, version = 1)]
//! #[derive(Serialize, Deserialize, Clone, Debug)]
//! pub struct Product {
//!     #[primary_key]
//!     pub code: String,
//! }
//!
//! #[haplak_db::model(table_id = 3, version = 1)]
//! #[derive(Serialize, Deserialize, Clone, Debug)]
//! pub struct Order {
//!     #[primary_key]
//!     pub id: u64,
//!     /// Who bought it.
//!     #[index]
//!     pub customer: Id<User>,
//! }
//!
//! fn customer(tx: &mut haplak_db::Tx<'_>, order: &Order) -> Result<Option<User>, haplak_db::Error> {
//!     tx.follow(&order.customer)
//! }
//!
//! fn orders_of(tx: &mut haplak_db::Tx<'_>, user: &User) -> Result<Vec<Order>, haplak_db::Error> {
//!     tx.all_by(OrderIndex::customer, &Id::of(user))
//! }
//!
//! let ann = Id::<User>::new("ann".to_string());
//! assert_eq!(serde_json::to_string(&ann).unwrap(), r#""ann""#, "stored as the key itself");
//! ```
//!
//! Each of these is refused by the compiler. Looking up a reference in another table:
//!
//! ```compile_fail
//! # use haplak_db::Id;
//! # use serde::{Deserialize, Serialize};
//! # #[haplak_db::model(table_id = 1, version = 1)]
//! # #[derive(Serialize, Deserialize, Clone, Debug)]
//! # pub struct User { #[primary_key] pub username: String }
//! # #[haplak_db::model(table_id = 2, version = 1)]
//! # #[derive(Serialize, Deserialize, Clone, Debug)]
//! # pub struct Product { #[primary_key] pub code: String }
//! fn wrong(tx: &mut haplak_db::Tx<'_>, customer: &Id<User>) -> Result<Option<Product>, haplak_db::Error> {
//!     tx.get::<Product, _>(customer)
//! }
//! ```
//!
//! Following it as another table's row:
//!
//! ```compile_fail
//! # use haplak_db::Id;
//! # use serde::{Deserialize, Serialize};
//! # #[haplak_db::model(table_id = 1, version = 1)]
//! # #[derive(Serialize, Deserialize, Clone, Debug)]
//! # pub struct User { #[primary_key] pub username: String }
//! # #[haplak_db::model(table_id = 2, version = 1)]
//! # #[derive(Serialize, Deserialize, Clone, Debug)]
//! # pub struct Product { #[primary_key] pub code: String }
//! fn wrong(tx: &mut haplak_db::Tx<'_>, customer: &Id<User>) -> Result<Option<Product>, haplak_db::Error> {
//!     tx.follow(customer)
//! }
//! ```
//!
//! Finding rows by a referring index with a bare key:
//!
//! ```compile_fail
//! # use haplak_db::Id;
//! # use serde::{Deserialize, Serialize};
//! # #[haplak_db::model(table_id = 1, version = 1)]
//! # #[derive(Serialize, Deserialize, Clone, Debug)]
//! # pub struct User { #[primary_key] pub username: String }
//! # #[haplak_db::model(table_id = 3, version = 1)]
//! # #[derive(Serialize, Deserialize, Clone, Debug)]
//! # pub struct Order { #[primary_key] pub id: u64, #[index] pub customer: Id<User> }
//! fn wrong(tx: &mut haplak_db::Tx<'_>) -> Result<Vec<Order>, haplak_db::Error> {
//!     tx.all_by(OrderIndex::customer, "ann")
//! }
//! ```
//!
//! Or with another table's reference:
//!
//! ```compile_fail
//! # use haplak_db::Id;
//! # use serde::{Deserialize, Serialize};
//! # #[haplak_db::model(table_id = 1, version = 1)]
//! # #[derive(Serialize, Deserialize, Clone, Debug)]
//! # pub struct User { #[primary_key] pub username: String }
//! # #[haplak_db::model(table_id = 2, version = 1)]
//! # #[derive(Serialize, Deserialize, Clone, Debug)]
//! # pub struct Product { #[primary_key] pub code: String }
//! # #[haplak_db::model(table_id = 3, version = 1)]
//! # #[derive(Serialize, Deserialize, Clone, Debug)]
//! # pub struct Order { #[primary_key] pub id: u64, #[index] pub customer: Id<User> }
//! fn wrong(tx: &mut haplak_db::Tx<'_>, product: &Id<Product>) -> Result<Vec<Order>, haplak_db::Error> {
//!     tx.all_by(OrderIndex::customer, product)
//! }
//! ```
//!
//! Or making a reference from a bare key by conversion (only [`Id::new`] does that, so it can
//! be found):
//!
//! ```compile_fail
//! # use haplak_db::Id;
//! # use serde::{Deserialize, Serialize};
//! # #[haplak_db::model(table_id = 1, version = 1)]
//! # #[derive(Serialize, Deserialize, Clone, Debug)]
//! # pub struct User { #[primary_key] pub username: String }
//! let ann: Id<User> = "ann".to_string().into();
//! ```
//!
//! An `Id` is never checked: a field the database checks is a [`crate::Ref`].
//!
//! Pure: no IO, clocks or threads.

use crate::core::fields::{Describe, Shape};
use crate::core::key::ToKey;
use crate::model::Model;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::cmp::Ordering;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::marker::PhantomData;

/// A reference to a row of model `M`: its primary key, typed by the table it names.
/// Serialised, and indexed, exactly as the key; follow it with [`crate::Tx::follow`].
pub struct Id<M: Model> {
    key: M::Key,
    // `fn() -> M`: `Send`, `Sync` and covariant whatever `M` is, and owns no `M`.
    _model: PhantomData<fn() -> M>,
}

impl<M: Model> Id<M> {
    /// The reference to `row`.
    pub fn of(row: &M) -> Self {
        Id::new(row.primary_key())
    }

    /// A reference made from a key from outside (a URL, a form): nothing checks that it
    /// names a row, or that it was meant for this table.
    pub fn new(key: M::Key) -> Self {
        Id { key, _model: PhantomData }
    }

    /// The key it holds.
    pub fn key(&self) -> &M::Key {
        &self.key
    }

    pub fn into_key(self) -> M::Key {
        self.key
    }
}

// Written by hand, so that each needs only `M::Key` to have it (derives would need `M` to).

impl<M: Model> Clone for Id<M>
where
    M::Key: Clone,
{
    fn clone(&self) -> Self {
        Id::new(self.key.clone())
    }
}

impl<M: Model> Copy for Id<M> where M::Key: Copy {}

impl<M: Model> PartialEq for Id<M>
where
    M::Key: PartialEq,
{
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key
    }
}

impl<M: Model> Eq for Id<M> where M::Key: Eq {}

impl<M: Model> PartialOrd for Id<M>
where
    M::Key: PartialOrd,
{
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        self.key.partial_cmp(&other.key)
    }
}

impl<M: Model> Ord for Id<M>
where
    M::Key: Ord,
{
    fn cmp(&self, other: &Self) -> Ordering {
        self.key.cmp(&other.key)
    }
}

impl<M: Model> Hash for Id<M>
where
    M::Key: Hash,
{
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.key.hash(state)
    }
}

/// `Id<User>("ann")`.
impl<M: Model> fmt::Debug for Id<M>
where
    M::Key: fmt::Debug,
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Id<{}>({:?})", M::NAME, self.key)
    }
}

/// The key, as it would appear in a URL: `ann`.
impl<M: Model> fmt::Display for Id<M>
where
    M::Key: fmt::Display,
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.key.fmt(f)
    }
}

impl<M: Model> Serialize for Id<M>
where
    M::Key: Serialize,
{
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.key.serialize(s)
    }
}

impl<'de, M: Model> Deserialize<'de> for Id<M>
where
    M::Key: Deserialize<'de>,
{
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        M::Key::deserialize(d).map(Id::new)
    }
}

/// Indexed as its key, so a secondary key of `Id<M>`s orders as `M`'s primary keys do.
impl<M: Model> ToKey for Id<M> {
    fn write_key(&self, out: &mut Vec<u8>) {
        self.key.write_key(out)
    }
}

impl<M: Model> Describe for Id<M>
where
    M::Key: Describe,
{
    fn shape() -> Shape {
        Shape::Id { model: M::NAME.to_string(), key: Box::new(M::Key::shape()) }
    }
}
