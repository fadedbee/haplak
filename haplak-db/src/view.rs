//! Views: a model's row read together with totals that other models keep for it, and values
//! worked out from those, as one value. `#[haplak_db::db_view(of = Product)]` on a struct of a
//! product (`#[row]`), the sum of its basket lines' quantities
//! (`#[sum(BasketLineSum::quantity_by_product)] held: u32`) and what that leaves
//! (`#[value(product.stock - held)] available: u32`) makes a view a page reads, and watches, as
//! it would the model:
//!
//! ```ignore
//! let product = tx.get::<Stocked, _>(&id)?;           // by the product's key
//! let all = tx.range::<Stocked>(..)?;                 // or a range of keys
//! let rows = tx.range_by(ProductIndex::price_pence, ..)?;
//! let cheapest = tx.view_each::<Stocked>(rows)?;      // rows read any other way
//! let gone = tx.select(&query!(FROM Stocked WHERE stock <= 5 AND available = 0))?;
//! let watch = db.watch::<Stocked>(id..=id)?;          // its row, and its total
//! ```
//!
//! Nothing is stored for a view: each total is read as `tx.sum_by` reads it (one number,
//! however many rows it adds up), and in a `write` conflicts only if it has changed.
//!
//! The data console and its pages know a view once [`crate::Models::view`] has named it.

use crate::pure::amount::Amount;
use crate::pure::envelope::{KeyRange, TableId};
use crate::pure::fields::{FieldDef, FieldsDef};
use crate::pure::key::{Key, ToKey};
use crate::pure::schema::ModelDef;
use crate::database::Database;
use crate::model::{Model, Sum};
use crate::tx::Tx;
use crate::watch::{ViewWatch, Watch};
use crate::{Error, Ref};

/// What `tx.get`, `tx.range` and `tx.first_n` read by key: a model's rows, or a view of them.
pub trait Readable: Sized {
    type Key: ToKey;
    #[doc(hidden)]
    fn get_in(tx: &mut Tx<'_>, key: &Key) -> Result<Option<Self>, Error>;
    #[doc(hidden)]
    fn first_n_in(tx: &mut Tx<'_>, range: &KeyRange, limit: usize) -> Result<Vec<Self>, Error>;
}

impl<M: Model> Readable for M {
    type Key = M::Key;
    fn get_in(tx: &mut Tx<'_>, key: &Key) -> Result<Option<M>, Error> {
        tx.get_row::<M>(key)
    }
    fn first_n_in(tx: &mut Tx<'_>, range: &KeyRange, limit: usize) -> Result<Vec<M>, Error> {
        tx.first_n_rows::<M>(range, limit)
    }
}

/// What `db.watch` watches: a model's rows (giving [`Watch`]), or a view's (giving
/// [`ViewWatch`]).
pub trait Watchable: Readable {
    type Watch: crate::watch::WatchOf;
    #[doc(hidden)]
    fn watch_in(db: &Database, range: KeyRange) -> Result<Self::Watch, Error>;
}

impl<M: Model> Watchable for M {
    type Watch = Watch<M>;
    fn watch_in(db: &Database, range: KeyRange) -> Result<Watch<M>, Error> {
        db.watch_rows::<M>(range)
    }
}

/// A view: a row of `Of`, with totals other models keep for it, and values worked out from
/// them. Implemented by `#[haplak_db::db_view(of = ..)]`.
pub trait View: Readable<Key = <Self::Of as Model>::Key> + Watchable<Watch = ViewWatch<Self>> {
    /// Its Rust name, which queries and the data console call it by.
    const NAME: &'static str;
    /// The field holding its row.
    #[doc(hidden)]
    const ROW: &'static str;
    type Of: Model<Key: serde::de::DeserializeOwned>;

    /// The view of `row`: its totals read, each as `tx.sum_by` reads it.
    fn of(tx: &mut Tx<'_>, row: Self::Of) -> Result<Self, Error> {
        let key = row.primary_key().to_key();
        let totals = Self::summed().iter().map(|s| tx.view_total(s, &key)).collect::<Result<Vec<_>, _>>()?;
        Self::from_totals(row, &totals)
    }

    /// The row it is of.
    fn row(&self) -> &Self::Of;

    /// Its totals' sums, in the order of its fields: what it reads, and what a watch of it
    /// watches, beside its rows.
    fn summed() -> Vec<ViewSum>;

    /// The view of `row`, given its totals (as [`View::summed`] lists them).
    #[doc(hidden)]
    fn from_totals(row: Self::Of, totals: &[Amount]) -> Result<Self, Error>;

    /// Its own fields, for the data console: each total, and each value worked out.
    #[doc(hidden)]
    fn own_fields() -> Vec<(FieldDef, ViewFrom)>;

    /// Those fields' values, as serde writes them.
    #[doc(hidden)]
    fn own_json(&self) -> Result<Vec<ViewJson>, Error>;
}

/// A sum a view shows a group's total of: one grouped by a reference to the view's model.
#[derive(Clone, Copy, Debug)]
pub struct ViewSum {
    pub model: TableId,
    pub model_name: &'static str,
    pub sum: &'static str,
    /// The index that groups it.
    pub by: &'static str,
    /// Its model's fields and definition, for the console to see what it adds up.
    pub(crate) described: fn() -> (FieldsDef, ModelDef),
}

/// What one of a view's own fields is made from.
#[doc(hidden)]
#[derive(Clone, Copy, Debug)]
pub enum ViewFrom {
    /// A total: the next of [`View::summed`].
    Sum,
    /// An expression, in which these names appear (fields, among others).
    Value(&'static [&'static str]),
}

/// A field's value, as serde writes it.
#[doc(hidden)]
pub type ViewJson = serde_json::Value;

#[doc(hidden)]
pub fn view_json<T: serde::Serialize>(value: &T) -> Result<ViewJson, Error> {
    crate::pure::json::to_json(value).map_err(|e| Error::Encode(format!("a view's field: {e}")))
}

/// A total, as sum `sum`'s type, then as the view's field's (`what`).
#[doc(hidden)]
pub fn view_total<M: Model, G: ?Sized, T: TryFrom<Amount>, F: TryFrom<T>>(sum: Sum<M, G, T>, total: Amount, what: &str) -> Result<F, Error> {
    F::try_from(crate::tx::total(&sum, total)?).map_err(|_| Error::Decode(format!("{what}: the total doesn't fit the field's type")))
}

/// `tx.get` of a view: the row, and its totals. (Called by the code `#[haplak_db::db_view]`
/// writes.)
#[doc(hidden)]
pub fn view_get<V: View>(tx: &mut Tx<'_>, key: &Key) -> Result<Option<V>, Error> {
    match tx.get_row::<V::Of>(key)? {
        Some(row) => V::of(tx, row).map(Some),
        None => Ok(None),
    }
}

/// `tx.first_n` of a view.
#[doc(hidden)]
pub fn view_first_n<V: View>(tx: &mut Tx<'_>, range: &KeyRange, limit: usize) -> Result<Vec<V>, Error> {
    let rows = tx.first_n_rows::<V::Of>(range, limit)?;
    rows.into_iter().map(|row| V::of(tx, row)).collect()
}

/// `db.watch` of a view.
#[doc(hidden)]
pub fn view_watch<V: View>(db: &Database, range: KeyRange) -> Result<ViewWatch<V>, Error> {
    db.watch_view::<V>(range)
}

/// A view's total: one grouped by a reference to the view's model `P`, so each of its
/// groups is a row of `P`. A sum grouped otherwise is a type error here, where the view is
/// declared.
#[doc(hidden)]
pub fn view_sum<P: Model, M: Model, T>(sum: Sum<M, Ref<P>, T>) -> ViewSum {
    ViewSum { model: M::TABLE_ID, model_name: M::NAME, sum: sum.name(), by: sum.by().expect("a sum grouped by a reference has an index"), described: || (M::fields(), M::definition()) }
}
