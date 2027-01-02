//! `#[haplak_db::model]`: makes a struct a haplak-db model.
//!
//! ```ignore
//! #[haplak_db::model(table_id = 1, version = 1)]          // encoding = "postcard" to opt in
//! #[derive(Serialize, Deserialize, Clone, Debug)]
//! struct Account {
//!     #[primary_key]                                 // #[primary_key(serial)]: numbered 1, 2, 3
//!     id: u64,
//!     #[index(unique)]
//!     email: String,
//!     #[index(optional)]                     // an Option<T>: None is not indexed
//!     team: Option<u32>,
//!     branch: Ref<Branch>,                           // always names a branch that exists
//!     referred_by: Option<Ref<Account>>,             // None once that account is removed
//!     cards: Vec<Card>,                              // a #[haplak_db::embedded] struct
//!     #[blob]                                        // a file, kept beside the log
//!     photo: Option<Blob>,
//!     balance_pence: i64,
//!     #[export(skip)]                                // personal: left out of exports
//!     phone: String,
//!     #[secret]                                      // never shown by the data console, or exported
//!     pin_hash: String,
//!     opened_at: AgreedTime,                         // filled in as the write commits
//!     #[deadline]                                    // the app's handler runs once it passes
//!     closes_at: Option<ClusterTime>,
//! }
//! ```
//!
//! It also describes the fields (`Model::fields`), for tools that turn rows into typed
//! columns: each field's serde name (after `rename` and `rename_all`) and shape, found
//! through `haplak_db::Describe` (anything else is JSON), and its `#[sql(..)]` hints:
//! `mariadb_type = ".."` and `postgres_type = ".."` (a column type). The `#[sql(..)]`
//! attributes are removed from the struct.
//!
//! Times are typed (see `haplak_db::pure::time`): a field of another crate's time type, or an
//! integer named like a time (`opened_at`, `changed_ms`), is refused, with the type to use
//! instead. An integer that isn't a time, whatever its name, says `#[not_a_time]`.
//!
//! `#[deadline]` is for a `ClusterTime` or an `Option<ClusterTime>`: an index, and a promise
//! that `Database::on_deadline` gives what to do once it passes.
//!
//! An index over several fields goes on the model's line, and so does one over what a function
//! makes of the whole row; a field's own may be over what a function makes of it:
//!
//! ```ignore
//! #[haplak_db::model(
//!     table_id = 2, version = 1,
//!     index(fields(customer, placed_at)),                  // OrderIndex::customer_placed_at
//!     index(fields(shop, number), unique),
//!     index(name = "total", by = Order::total, key = i64), // fn total(&self) -> i64
//! )]
//! struct Order {
//!     #[index(by = lower)]                                 // fn lower(email: &str) -> String
//!     email: String,
//!     ..
//! }
//! ```
//!
//! The functions must be pure, as every node must make the same keys of a row. `optional`
//! leaves out a row with a `None` among the fields (or for which the function of the row
//! returns `None`). What an index is over is recorded with its version: to change it, or the
//! function, give the index a new `name` in a new version, and migrate.
//!
//! Every `Ref<M>` a row holds is a checked reference, found through `haplak_db::References`
//! (at any depth, through `Option`s, `Vec`s and `#[haplak_db::embedded]` structs) and indexed
//! under its path (`branch`, `cards.issuer`). Deleting the row it names is refused, and every
//! node refuses a transaction that would leave it naming a row that doesn't exist. A top-level
//! `Option<Ref<M>>` is set to `None` instead (`"set_null"`), unless it says
//! `#[reference(on_delete = "restrict")]`. Either may say `"cascade"`: its row is then deleted
//! too. A top-level reference gets a key constant
//! (`AccountIndex::branch`) whether or not it is also a `#[index]`.
//!
//! A **sum** keeps the total of a whole-number field (`u8` to `u64`, `i8` to `i64`, or an
//! `Option` of one, `None` adding nothing) over the whole table, or for each key of one of the
//! model's indexes (`by`), as rows are written: SQL's `SUM`, without reading the rows. It goes on
//! the field, or on the model's line, where it may add up what a pure function makes of the row:
//!
//! ```ignore
//! #[haplak_db::model(table_id = 7, version = 1,
//!     sum(of = total_pence, by = customer, name = "spent"),   // OrderSum::spent
//!     sum(value = Order::net, name = "net"))]                 // fn net(&self) -> i64
//! struct Order {
//!     #[primary_key(serial)] id: u64,
//!     #[index] placed_on: Date,
//!     customer: Ref<Customer>,
//!     #[sum]                   // OrderSum::total_pence: the whole table
//!     #[sum(by = placed_on)]   // OrderSum::total_pence_by_placed_on: each day
//!     total_pence: u64,
//!     ..
//! }
//! ```
//!
//! A total has the field's signedness, and is wide enough for at least 2^48 rows (281 million
//! million) to add up without overflowing, whatever their values:
//!
//! | the field | its total | rows that can't overflow it |
//! |---|---|---|
//! | `u8`, `i8` | `u64`, `i64` | 2^56 |
//! | `u16`, `i16` | `u64`, `i64` | 2^48 |
//! | `u32`, `i32` | `u128`, `i128` | 2^96 |
//! | `u64`, `i64` (and a function, which returns an `i64`) | `u128`, `i128` | 2^64 |
//!
//! Every node refuses a write that would take a total past its type. A `u128` or an `i128` is
//! refused (nothing is wider, so two rows could overflow its total), and so are floats (a total
//! would depend on the order of adding), and `usize` and `isize` (whose size depends on the
//! machine). A field with a bound (`#[at_least(..)]`, `#[at_most(..)]`) is a sum too, so the same goes
//! for it.
//!
//! It generates `OrderSum`, with one constant per sum, for `tx.sum(..)` and
//! `tx.sum_by(.., &day)`. As for an index, a new version can't change what a sum adds up or how
//! it groups: give it a new `name`, and migrate.
//!
//! It implements `haplak_db::Model` and generates `AccountIndex`, with one constant per
//! index (`AccountIndex::email`, a `haplak_db::Index<Account, String>`), for
//! `tx.get_by(AccountIndex::email, "ann@example.com")`. The `#[primary_key]`, `#[index]` and
//! `#[sum]` markers are removed from the struct.
//!
//! The generated code names haplak-db's items through `::haplak_db` when the calling
//! crate depends on haplak-db, or `::haplak::db` when it depends only on haplak (found
//! from its `Cargo.toml`). An app that reaches haplak-db some other way (re-exporting
//! haplak under another name, say) says where: `crate = "my_reexport::db"`, as serde's
//! `#[serde(crate = "..")]`.

mod described;
mod query;
mod view;

use proc_macro::TokenStream;
use proc_macro2::Span;
use quote::{format_ident, quote};
use syn::parse::Parser;
use syn::punctuated::Punctuated;
use syn::{Data, DeriveInput, Expr, ExprLit, Fields, GenericArgument, Ident, Lit, Meta, PathArguments, Token, Type};

thread_local! {
    /// The path [`expand`] chose for this expansion, for the helpers it calls.
    static DB_PATH: std::cell::RefCell<Option<proc_macro2::TokenStream>> = const { std::cell::RefCell::new(None) };
}

/// The path to haplak-db's items in this expansion: `crate = ".."` if given, else what
/// [`found_path`] finds.
fn db_path() -> proc_macro2::TokenStream {
    DB_PATH.with(|p| p.borrow().clone()).unwrap_or_else(found_path)
}

/// The path to haplak-db's items in the calling crate's code: `::haplak_db` (or its
/// renamed dependency) when the crate depends on haplak-db or is haplak-db (whose `extern
/// crate self as haplak_db;` makes the path work inside it), else `::haplak::db` when it
/// depends only on haplak, which re-exports haplak-db. If neither is found,
/// `::haplak_db`, so the error names the crate to add.
fn found_path() -> proc_macro2::TokenStream {
    use proc_macro_crate::{FoundCrate, crate_name};
    match crate_name("haplak-db") {
        Ok(FoundCrate::Itself) => return quote!(::haplak_db),
        Ok(FoundCrate::Name(name)) => {
            let name = Ident::new(&name, Span::call_site());
            return quote!(::#name);
        }
        Err(_) => {}
    }
    match crate_name("haplak") {
        Ok(FoundCrate::Name(name)) => {
            let name = Ident::new(&name, Span::call_site());
            quote!(::#name::db)
        }
        _ => quote!(::haplak_db),
    }
}

/// A read, in a SQL-like language checked as the crate compiles: a `haplak_db::Query`, run by
/// `tx.select` (the rows), `tx.select_one` (the one row, or `None`) and `tx.select_count`, and
/// watched by `db.watch_query`; or, for totals, a `haplak_db::GroupQuery` (`GROUP BY`, run by
/// `tx.select`) or a `haplak_db::ValueQuery` (one `COUNT(*)`, `SUM`, `MIN` or `MAX`, run by
/// `tx.select_value`).
///
/// ```ignore
/// use haplak_db::query;
///
/// let low: Vec<Product> = tx.select(&query!(FROM Product WHERE stock <= {low} AND NOT discontinued))?;
/// let mine: Vec<Order> = tx.select(&query!(FROM Order WHERE customer = {me} ORDER BY id DESC LIMIT 20))?;
/// let page: Vec<Product> = tx.select(&query!(FROM Product USE INDEX (on_sale) LIMIT {want}))?;
/// let names: Vec<(String, u64)> = tx.select(&query!(SELECT name, price_pence FROM Product))?;
/// let teapot: Option<Product> = tx.select_one(&query!(FROM Product WHERE code = {code}))?;
/// let theirs: Vec<(Order, User)> = tx.select(&query!(FROM Order JOIN User WHERE User.admin))?;
///
/// let spent: Vec<(Ref<User>, usize, u128)> =
///     tx.select(&query!(SELECT customer, COUNT(*), SUM(total_pence) FROM Order GROUP BY customer))?;
/// let takings: u128 = tx.select_value(&query!(SELECT SUM(total_pence) FROM Order WHERE customer = {me}))?;
/// let cheapest: Option<u64> = tx.select_value(&query!(SELECT MIN(price_pence) FROM Product))?;
/// ```
///
/// ```text
/// query      := [SELECT projection [INTO Type]] FROM Model [USE INDEX "(" index ")"] [join]*
///               [WHERE expr] [GROUP BY field ("," field)*] [ORDER BY order ("," order)*]
///               [LIMIT count]
/// projection := "*" | item ("," item)*
/// item       := field | COUNT "(" "*" ")" | SUM "(" field ")" | MIN "(" field ")" | MAX "(" field ")"
/// join       := JOIN Model [ON field "=" field]
/// order      := (field | COUNT "(" "*" ")" | SUM "(" field ")") [ASC | DESC]
/// expr       := expr OR expr | expr AND expr | NOT expr | "(" expr ")"
///             | field cmp value | field BETWEEN value AND value
///             | field IN "(" value ("," value)* ")" | field IN {rust_expr}
///             | field LIKE "prefix%" | field IS [NOT] NULL | field          (a bool field)
/// cmp        := "=" | "!=" | "<" | "<=" | ">" | ">="
/// value      := number | "string" | TRUE | FALSE | {rust_expr}
/// count      := number | {rust_expr}
/// field      := name | Model "." name
/// ```
///
/// Keywords are in capitals and strings use double quotes. A `{rust_expr}` (a hole) is
/// evaluated once, when the query is made, and borrowed; its value is compared as a key, and
/// never becomes text, so nothing it holds can change the query. A `Ref<M>` field compares
/// with an `Id<M>`, and an `Id<M>` field with a `Ref<M>`. Models and fields have their Rust
/// names, and fields compare as Rust compares them: an `Option` field with a value compares
/// its `Some` (`None` is below every `Some`, and there is no three-valued `NULL`: test for it
/// with `IS NULL`). Strings compare by bytes, and `LIKE` takes only a prefix.
///
/// **What it gives.** `SELECT *`, or no `SELECT`, gives whole rows: the model's, or with a
/// `JOIN`, a tuple of each model's row (`(Order, User)`). One field selected gives its values;
/// several give tuples, or fill a struct of your own by name with `INTO`. With a `JOIN`, every
/// field is written `Model.field`. Without `ORDER BY`, rows come in the order of the key read.
///
/// **How it reads.** The query reads a range of the primary key or of an index, chosen from
/// the `WHERE` terms joined by `AND` (`USE INDEX` chooses one by name, and is how an index made
/// by a function is read; an optional index is read only for a query that leaves out the rows
/// it does, such as with `field IS NOT NULL`). What is left of the `WHERE` filters the rows
/// read. A `LIMIT` stops the reading when the rows come in the order asked for, so `ORDER BY
/// id DESC LIMIT 20` under one key of an index reads twenty rows, as `last_n_by` does. A query
/// whose `WHERE` or `LIMIT` still has it read every row compiles with a warning, which
/// `#[allow(deprecated)]` allows. `query.explain()` says how it reads, and in a transaction a
/// query covers what the same `Tx` calls would, so it conflicts with the same writes.
///
/// **Joins.** Each `JOIN` looks up its model for each row read: by primary key when `ON` names
/// a top-level `Ref` or `Id` (`ON Order.customer = User.id`), or through the index of one the
/// other way (`ON User.id = Order.customer`). Only inner joins: a row with nothing to join, or
/// whose reference is `None`, is left out. `ON` may be left out when exactly one top-level
/// `Ref` links the two models. A reference inside a list or a struct can't be joined: use
/// `tx.follow` or `tx.belonging_to`.
///
/// **Totals.** Only what the database keeps is added up, and no row is read to do it; anything
/// else is a compile error naming the `#[index]` or `#[sum]` that would allow it. `GROUP BY a,
/// b` needs an index whose key is `(a, b)`: its kept counts are the groups, in key order
/// (`tx.count_each`). The `SELECT` gives any of the grouped fields, `COUNT(*)` and `SUM(f)`, in
/// any order, as a tuple (or one value); `SUM(f)` needs a sum of `f` kept by that index
/// (`#[sum(by = a)]` on `f`, read as `tx.sum_each` does). The `WHERE` may only narrow the
/// groups, with terms on the index's key. `ORDER BY` a total sorts the groups after reading
/// them all (with a `LIMIT`, that warns, as for rows). Without `GROUP BY`, one item is the
/// value: `COUNT(*)` as `tx.select_count` counts, `SUM(f)` from a kept sum (`tx.sum`, or
/// `tx.sum_by` for one key of its index, or a range of its groups added up), and `MIN(f)` or
/// `MAX(f)` as the first or last key of an index on `f` (`tx.min_by`, `tx.max_by`), `None` if
/// there are none. There is no `HAVING`, `AVG` or `COUNT(field)`, and totals don't `JOIN`
/// (but `COUNT(*)` counts joined rows).
///
/// **Pages.** There is no `OFFSET`. `query.after(&last)` gives the rows after `last`, a row the
/// query gave, so the next page starts where the last one ended, reading no rows to skip them.
/// For a `SELECT` of fields, they must include the order's fields and each model's primary key,
/// or `.after` is a compile error naming the fields to add. A grouped query pages the same way,
/// from a group that holds every grouped field (and what its `ORDER BY` names).
///
/// Reads only: writes stay `tx.insert`, `tx.update` and the rest.
#[proc_macro]
pub fn query(input: TokenStream) -> TokenStream {
    query::query(input.into()).into()
}

#[doc(hidden)]
#[proc_macro]
pub fn __view_expand(input: TokenStream) -> TokenStream {
    match view::expand_macro(input.into()) {
        Ok(ts) => ts.into(),
        Err(e) => e.to_compile_error().into(),
    }
}

#[doc(hidden)]
#[proc_macro]
pub fn __query_expand(input: TokenStream) -> TokenStream {
    query::expand(input.into()).into()
}

#[proc_macro_attribute]
pub fn model(attr: TokenStream, item: TokenStream) -> TokenStream {
    match expand(attr.into(), item.into()) {
        Ok(ts) => ts.into(),
        Err(e) => e.to_compile_error().into(),
    }
}

/// `#[haplak_db::db_view(of = Product)]`: a struct of a model's row (`#[row]`), totals other
/// models keep for it (`#[sum(BasketLineSum::quantity_by_product)]`, a sum grouped by a
/// reference to the model), and values worked out from those
/// (`#[value(product.stock - held)]`, an expression over the fields before it, by name; the
/// row's is a reference). It's read with `tx.get`, `tx.range` and `tx.first_n` by the model's
/// keys, and by `query!` (`FROM Stocked WHERE available = 0`), made from rows read any other
/// way with `tx.view_each`, and watched with `db.watch`. Nothing is stored for it. It derefs to
/// its row, so the row's fields and methods are its own (`stocked.name`). A total's field may
/// be any type its sum's total converts to (`u32` for a sum of `u32`s, whose total is a
/// `u64`): one that doesn't fit is an error.
#[proc_macro_attribute]
pub fn db_view(attr: TokenStream, item: TokenStream) -> TokenStream {
    match view::expand(attr.into(), item.into()) {
        Ok(ts) => ts.into(),
        Err(e) => e.to_compile_error().into(),
    }
}

/// `#[haplak_db::embedded]`: marks a struct stored inside a model's rows (a basket's `Line`), so
/// the `Ref`s in its fields are checked as the row's own are, each in the
/// index named by its path (`lines.product`). Its only argument is `crate = ".."`, as
/// `#[haplak_db::model]`'s. A `Ref` inside a struct without it is refused when the row is
/// written, so it can't be left unchecked by mistake.
#[proc_macro_attribute]
pub fn embedded(attr: TokenStream, item: TokenStream) -> TokenStream {
    match expand_embedded(attr.into(), item.into()) {
        Ok(ts) => ts.into(),
        Err(e) => e.to_compile_error().into(),
    }
}

fn expand_embedded(attr: proc_macro2::TokenStream, item: proc_macro2::TokenStream) -> syn::Result<proc_macro2::TokenStream> {
    let args = Punctuated::<Meta, Token![,]>::parse_terminated.parse2(attr)?;
    let mut db = found_path();
    for arg in args {
        match &arg {
            Meta::NameValue(nv) if nv.path.is_ident("crate") => {
                let Some(path) = lit_str(&nv.value) else { return Err(syn::Error::new_spanned(&nv.value, "expected a string")) };
                let path: syn::Path = syn::parse_str(&path)?;
                db = quote!(#path);
            }
            _ => return Err(syn::Error::new_spanned(arg, "expected `crate = \"..\"`")),
        }
    }
    let mut input: DeriveInput = syn::parse2(item)?;
    if !input.generics.params.is_empty() {
        return Err(syn::Error::new_spanned(&input.generics, "a #[haplak_db::embedded] struct cannot be generic"));
    }
    let Data::Struct(data) = &mut input.data else { return Err(syn::Error::new_spanned(&input.ident, "#[haplak_db::embedded] is for a struct")) };
    let mut untyped = Untyped::default();
    for field in data.fields.iter_mut() {
        untyped.check(field);
    }
    let mut walked = Vec::new();
    for (i, field) in data.fields.iter().enumerate() {
        if let Some(a) = field.attrs.iter().find(|a| a.path().is_ident("reference")) {
            return Err(syn::Error::new_spanned(a, "a Ref inside an embedded struct always restricts deletion: #[reference] is for a model's own fields"));
        }
        if serde_field(&field.attrs).skip {
            continue;
        }
        let (access, name) = match &field.ident {
            Some(f) => {
                let raw = f.to_string();
                (quote!(#f), raw.strip_prefix("r#").unwrap_or(&raw).to_string())
            }
            None => {
                let n = syn::Index::from(i);
                (quote!(#n), i.to_string())
            }
        };
        walked.push((access, name, field.ty.clone()));
    }
    let ident = &input.ident;
    let defs = walked.iter().map(|(_, n, ty)| quote!((&&#db::reference_probe::RefProbe::<#ty>::new()).ref_defs(&::std::format!("{}.{}", path, #n), out);));
    let keys = walked.iter().map(|(a, n, ty)| quote!((&&#db::reference_probe::RefProbe::<#ty>::new()).ref_keys(&self.#a, &::std::format!("{}.{}", path, #n), out);));
    let untyped = untyped.errors();
    Ok(quote! {
        #input
        #untyped

        impl #db::References for #ident {
            #[allow(clippy::needless_borrow, unused_variables)]
            fn ref_defs(path: &str, out: &mut ::std::vec::Vec<#db::RefDef>) {
                #[allow(unused_imports)]
                use #db::reference_probe::{NoRefs as _, Refers as _};
                #(#defs)*
            }

            #[allow(clippy::needless_borrow, unused_variables)]
            fn ref_keys(&self, path: &str, out: &mut ::std::vec::Vec<#db::IndexKey>) {
                #[allow(unused_imports)]
                use #db::reference_probe::{NoRefs as _, Refers as _};
                #(#keys)*
            }
        }
    })
}

/// One index, from a field's `#[index]` or `#[deadline]`, or an `index(..)` on the model's line.
struct IndexAttr {
    /// Its name, and its constant's (`OrderIndex::customer_placed_at`).
    name: String,
    constant: Ident,
    /// The key's type.
    ty: Type,
    unique: bool,
    optional: bool,
    over: Over,
}

/// What an index's keys are made from.
enum Over {
    /// One field.
    Field(Ident),
    /// Several, as a tuple: each with whether it is an `Option` that must not be `None`.
    Fields(Vec<(Ident, bool)>),
    /// What a function makes of a field, or of the row.
    By(syn::Path, Option<Ident>),
}

/// What is written in `#[index(..)]` on a field, or `index(..)` on the model's line.
#[derive(Default)]
struct IndexArgs {
    unique: bool,
    optional: bool,
    name: Option<Ident>,
    by: Option<syn::Path>,
    key: Option<Type>,
    fields: Vec<Ident>,
}

impl IndexArgs {
    /// One of its arguments. `fields(..)` is for the model's line only.
    fn arg(&mut self, m: syn::meta::ParseNestedMeta, on_model: bool) -> syn::Result<()> {
        if m.path.is_ident("unique") {
            self.unique = true;
        } else if m.path.is_ident("optional") {
            self.optional = true;
        } else if m.path.is_ident("name") {
            self.name = Some(m.value()?.parse::<syn::LitStr>()?.parse()?);
        } else if m.path.is_ident("by") {
            self.by = Some(m.value()?.parse()?);
        } else if m.path.is_ident("key") {
            self.key = Some(m.value()?.parse()?);
        } else if on_model && m.path.is_ident("fields") {
            let inner;
            syn::parenthesized!(inner in m.input);
            self.fields = Punctuated::<Ident, Token![,]>::parse_terminated(&inner)?.into_iter().collect();
        } else if on_model {
            return Err(m.error("expected `fields(..)`, `by = ..`, `key = ..`, `name = \"..\"`, `unique` or `optional`"));
        } else if m.path.is_ident("fields") {
            return Err(m.error("an index over several fields goes on the model's line: #[haplak_db::model(.., index(fields(a, b)))]"));
        } else {
            return Err(m.error("expected `unique`, `optional`, `name = \"..\"`, `by = ..` or `key = ..`"));
        }
        Ok(())
    }
}

/// One sum, from a field's `#[sum]` or a `sum(..)` on the model's line.
struct SumAttr {
    /// Its name, and its constant's (`OrderSum::total_pence_by_placed_day`).
    name: String,
    constant: Ident,
    /// The index that groups it.
    by: Option<Ident>,
    value: SumValue,
    /// The type of what it adds up (`u8` to `i128`), and of its total.
    of: &'static str,
    total: &'static str,
    /// `#[at_least(OtherSum::name)]`: each row's value is at least that sum, for the group
    /// that is the row.
    at_least: Option<syn::Path>,
    /// `#[at_most(OtherSum::name)]`: likewise, at most that sum.
    at_most: Option<syn::Path>,
}

/// What a sum adds up.
enum SumValue {
    /// A field, with whether it is an `Option`.
    Field(Ident, bool),
    /// What a function makes of the row.
    By(syn::Path),
}

/// What is written in `#[sum(..)]` on a field, or `sum(..)` on the model's line.
#[derive(Default)]
struct SumArgs {
    by: Option<Ident>,
    name: Option<Ident>,
    of: Option<Ident>,
    value: Option<syn::Path>,
}

impl SumArgs {
    /// One of its arguments. `of` and `value` are for the model's line only.
    fn arg(&mut self, m: syn::meta::ParseNestedMeta, on_model: bool) -> syn::Result<()> {
        if m.path.is_ident("by") {
            self.by = Some(m.value()?.parse()?);
        } else if m.path.is_ident("name") {
            self.name = Some(m.value()?.parse::<syn::LitStr>()?.parse()?);
        } else if on_model && m.path.is_ident("of") {
            self.of = Some(m.value()?.parse()?);
        } else if on_model && m.path.is_ident("value") {
            self.value = Some(m.value()?.parse()?);
        } else if on_model {
            return Err(m.error("expected `of = field` or `value = fn`, then `by = index` or `name = \"..\"`"));
        } else {
            return Err(m.error("expected `by = index` or `name = \"..\"`"));
        }
        Ok(())
    }
}

/// What a sum's type is, and its total's, of the same signedness: wide enough for at least 2^48
/// rows. (As `IntType::total` in haplak-db, which every node checks a total against.)
const SUMMABLE: [(&str, &str); 8] = [("u8", "u64"), ("u16", "u64"), ("u32", "u128"), ("u64", "u128"), ("i8", "i64"), ("i16", "i64"), ("i32", "i128"), ("i64", "i128")];

/// Whether a sum may add up a field of type `ty`: whether it is an `Option`, and its type and
/// its total's, or why not.
fn summable(ty: &Type) -> Result<(bool, &'static str, &'static str), String> {
    let (inner, optional) = match option_inner(ty) {
        Some(t) => (t, true),
        None => (ty.clone(), false),
    };
    if let Some((of, total)) = SUMMABLE.iter().find(|(n, _)| is_named(&inner, n)) {
        return Ok((optional, of, total));
    }
    if let Some(n) = ["usize", "isize"].iter().find(|n| is_named(&inner, n)) {
        return Err(format!("a sum adds up u8 to u64, or i8 to i64: not a {n}, whose size depends on the machine"));
    }
    if let Some(n) = ["u128", "i128"].iter().find(|n| is_named(&inner, n)) {
        let a = if *n == "i128" { "an" } else { "a" };
        return Err(format!("a sum adds up u8 to u64, or i8 to i64: not {a} {n}, as no type is wider for its total, which two rows could overflow"));
    }
    if ["f32", "f64"].iter().any(|n| is_named(&inner, n)) {
        return Err("a sum can't add up floats: its total would depend on the order rows were added in (keep money in whole pence)".into());
    }
    Err("a sum adds up a whole number: u8 to u64, or i8 to i64, or an Option of one".into())
}

/// A sum of field `field` (of type `ty`), named after it unless `name` says otherwise.
fn field_sum(field: &Ident, ty: &Type, by: Option<Ident>, name: Option<Ident>) -> syn::Result<SumAttr> {
    let (optional, of, total) = summable(ty).map_err(|why| syn::Error::new_spanned(ty, why))?;
    let constant = name.unwrap_or_else(|| match &by {
        Some(by) => format_ident!("{}_by_{}", plain(field), plain(by)),
        None => format_ident!("{}", plain(field)),
    });
    Ok(SumAttr { name: plain(&constant), constant, by, value: SumValue::Field(field.clone(), optional), of, total, at_least: None, at_most: None })
}

/// A sum from the model's line.
fn model_sum(args: SumArgs, at: &syn::MetaList, types: &[(Ident, Type)]) -> syn::Result<SumAttr> {
    let SumArgs { by, name, of, value } = args;
    match (of, value) {
        (Some(f), None) => {
            let Some((_, ty)) = types.iter().find(|(n, _)| *n == f) else { return Err(syn::Error::new_spanned(f, "the model has no such field")) };
            field_sum(&f, ty, by, name)
        }
        (None, Some(path)) => {
            let constant = name.ok_or_else(|| syn::Error::new_spanned(at, "a sum of what a function makes needs a `name = \"..\"`"))?;
            Ok(SumAttr { name: plain(&constant), constant, by, value: SumValue::By(path), of: "i64", total: "i128", at_least: None, at_most: None })
        }
        (Some(_), Some(_)) => Err(syn::Error::new_spanned(at, "a sum is of a field (`of = ..`), or of what a function makes of the row (`value = ..`): not both")),
        (None, None) => Err(syn::Error::new_spanned(at, "say what the sum adds up: `of = field`, or `value = fn`")),
    }
}

/// A field's name, as an index's: without the `r#` of one that is a keyword.
fn plain(f: &Ident) -> String {
    let raw = f.to_string();
    raw.strip_prefix("r#").unwrap_or(&raw).to_string()
}

/// The type a key is looked up by: an agreed time is looked for by a time anyone can make (the
/// keys are the same).
fn lookup_type(ty: &Type, db: &proc_macro2::TokenStream) -> proc_macro2::TokenStream {
    if is_named(ty, "AgreedTime") {
        return quote!(#db::ClusterTime);
    }
    match ty {
        Type::Tuple(t) => {
            let parts = t.elems.iter().map(|t| lookup_type(t, db));
            quote!((#(#parts,)*))
        }
        _ => match option_inner(ty).filter(|t| is_named(t, "AgreedTime")) {
            Some(_) => quote!(::core::option::Option<#db::ClusterTime>),
            None => quote!(#ty),
        },
    }
}

/// An index from the model's line, over the fields `types` lists.
fn model_index(args: IndexArgs, at: &syn::MetaList, types: &[(Ident, Type)]) -> syn::Result<IndexAttr> {
    let IndexArgs { unique, optional, name, by, key, fields } = args;
    if let Some(by) = by {
        if !fields.is_empty() {
            return Err(syn::Error::new_spanned(at, "an index is over `fields(..)`, or what `by` makes of the row: not both"));
        }
        let constant = name.ok_or_else(|| syn::Error::new_spanned(at, "an index over what a function makes needs a `name = \"..\"`"))?;
        let ty = key.ok_or_else(|| syn::Error::new_spanned(at, "say what type the function returns, as `key = ..`"))?;
        return Ok(IndexAttr { name: plain(&constant), constant, ty, unique, optional, over: Over::By(by, None) });
    }
    if let Some(key) = key {
        return Err(syn::Error::new_spanned(key, "`key` is the type `by` returns: an index over fields has theirs"));
    }
    if fields.len() < 2 || fields.len() > 6 {
        return Err(syn::Error::new_spanned(at, "an index here is over two to six fields, `index(fields(a, b))`: for one, mark the field #[index]"));
    }
    let mut parts = Vec::new();
    let mut key = Vec::new();
    for f in &fields {
        let Some((_, ty)) = types.iter().find(|(n, _)| n == f) else { return Err(syn::Error::new_spanned(f, "the model has no such field")) };
        if unique && find_type(ty, &|n| n == "AgreedTime").is_some() {
            return Err(syn::Error::new_spanned(f, "an AgreedTime can't have a unique index: two writes agreed together have the same one"));
        }
        let inner = option_inner(ty).filter(|_| optional);
        parts.push((f.clone(), inner.is_some()));
        key.push(inner.unwrap_or_else(|| ty.clone()));
    }
    if optional && !parts.iter().any(|(_, o)| *o) {
        return Err(syn::Error::new_spanned(at, "an optional index has an Option<T> among its fields"));
    }
    let constant = name.unwrap_or_else(|| Ident::new(&fields.iter().map(plain).collect::<Vec<_>>().join("_"), at.path.segments[0].ident.span()));
    let ty = syn::parse2(quote!((#(#key),*)))?;
    Ok(IndexAttr { name: plain(&constant), constant, ty, unique, optional, over: Over::Fields(parts) })
}

/// Types of other crates that are times, and what to use instead.
const TIME_TYPES: [&str; 9] = ["LocalTime", "SystemTime", "DateTime", "NaiveDateTime", "OffsetDateTime", "PrimitiveDateTime", "Timestamp", "Zoned", "Instant"];
/// How a field that holds a time as a number tends to be named.
const TIME_NAMES: [&str; 5] = ["_ms", "_us", "_secs", "_at", "_timestamp"];
const INTEGERS: [&str; 8] = ["u32", "u64", "u128", "usize", "i32", "i64", "i128", "isize"];
const USE_INSTEAD: &str = "`AgreedTime` (when this write was agreed), `ClusterTime` (from `db.now()`), `ExternalTime` (someone else's clock) or `Date`";

/// The first type, in `ty` or the arguments of its `Option`s, `Vec`s and such, that `found`
/// picks, by its last name.
fn find_type(ty: &Type, found: &impl Fn(&str) -> bool) -> Option<String> {
    match ty {
        Type::Path(p) => {
            let seg = p.path.segments.last()?;
            let name = seg.ident.to_string();
            if found(&name) {
                return Some(name);
            }
            let PathArguments::AngleBracketed(args) = &seg.arguments else { return None };
            args.args.iter().find_map(|a| match a {
                GenericArgument::Type(t) => find_type(t, found),
                _ => None,
            })
        }
        Type::Tuple(t) => t.elems.iter().find_map(|t| find_type(t, found)),
        Type::Array(a) => find_type(&a.elem, found),
        _ => None,
    }
}

/// The fields refused for holding a time without saying whose. Each is an error of its own,
/// beside the rest of what the macro makes: without that, every use of the struct would be
/// an error too.
#[derive(Default)]
struct Untyped(Vec<syn::Error>);

impl Untyped {
    fn check(&mut self, field: &mut syn::Field) {
        let stored = !serde_field(&field.attrs).skip;
        if let Err(e) = check_time(field)
            && stored
        {
            self.0.push(e);
        }
    }

    fn errors(&self) -> proc_macro2::TokenStream {
        self.0.iter().map(syn::Error::to_compile_error).collect()
    }
}

/// Takes `#[not_a_time]` off a field, and refuses one that holds a time without saying whose.
fn check_time(field: &mut syn::Field) -> syn::Result<()> {
    let had = field.attrs.len();
    field.attrs.retain(|a| !a.path().is_ident("not_a_time"));
    if field.attrs.len() < had {
        return Ok(());
    }
    if let Some(t) = find_type(&field.ty, &|n| TIME_TYPES.contains(&n)) {
        let why = match t.as_str() {
            "LocalTime" | "Instant" => "is this node's own clock, which the other nodes can't trust, so it can't be stored",
            _ => "doesn't say whose clock it came from",
        };
        return Err(syn::Error::new_spanned(&field.ty, format!("{t} {why}: use {USE_INSTEAD}")));
    }
    let name = field.ident.as_ref().map(|i| i.to_string()).unwrap_or_default();
    let like = TIME_NAMES.iter().any(|n| name.ends_with(n)) || TIME_NAMES.iter().any(|n| name == n[1..]);
    if like && let Some(t) = find_type(&field.ty, &|n| INTEGERS.contains(&n)) {
        return Err(syn::Error::new_spanned(&field.ty, format!("`{name}` looks like a time held as a {t}: use {USE_INSTEAD}, or mark it #[not_a_time]")));
    }
    Ok(())
}

/// A top-level field that is a `Ref<M>` or an `Option<Ref<M>>`.
struct TopRef {
    field: Ident,
    /// `Ref<M>` itself (the `Option` taken off).
    ty: Type,
    /// `"restrict"`, `"set_null"` or `"cascade"`: without a `#[reference(on_delete = "..")]`, an
    /// `Option` is set to null, and a `Ref` restricts.
    on_delete: String,
}

/// What `fields()` says about one field.
struct Described {
    name: String,
    /// The field's Rust name, where serde's differs (`r#` left off).
    rust_name: Option<String>,
    shape: proc_macro2::TokenStream,
    primary: bool,
    serial: bool,
    index: Option<String>,
    flatten: bool,
    mariadb_type: Option<String>,
    postgres_type: Option<String>,
    export_skip: bool,
    secret: bool,
}

/// The parts of `#[serde(..)]` that change a field's name or shape.
#[derive(Default)]
struct SerdeField {
    rename: Option<String>,
    skip: bool,
    flatten: bool,
    custom: bool,
}

fn lit_str(e: &Expr) -> Option<String> {
    match e {
        Expr::Lit(ExprLit { lit: Lit::Str(s), .. }) => Some(s.value()),
        _ => None,
    }
}

/// The serialised name from `rename = ".."` or `rename(serialize = "..")`.
fn serialize_name(meta: &Meta) -> Option<String> {
    match meta {
        Meta::NameValue(nv) => lit_str(&nv.value),
        Meta::List(l) => {
            let inner = l.parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated).ok()?;
            inner.iter().find_map(|m| match m {
                Meta::NameValue(nv) if nv.path.is_ident("serialize") => lit_str(&nv.value),
                _ => None,
            })
        }
        Meta::Path(_) => None,
    }
}

/// Every `#[serde(..)]` item among `attrs` (unparseable ones are left to serde to report).
fn serde_items(attrs: &[syn::Attribute]) -> Vec<Meta> {
    attrs
        .iter()
        .filter(|a| a.path().is_ident("serde"))
        .filter_map(|a| a.parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated).ok())
        .flat_map(|p| p.into_iter())
        .collect()
}

fn serde_field(attrs: &[syn::Attribute]) -> SerdeField {
    let mut out = SerdeField::default();
    for m in serde_items(attrs) {
        let p = m.path();
        if p.is_ident("rename") {
            out.rename = serialize_name(&m).or(out.rename);
        } else if p.is_ident("skip") || p.is_ident("skip_serializing") {
            out.skip = true;
        } else if p.is_ident("flatten") {
            out.flatten = true;
        } else if p.is_ident("with") || p.is_ident("serialize_with") {
            out.custom = true;
        }
    }
    out
}

/// serde's `rename_all` rule, applied to a snake_case field name.
fn rename_all(rule: &str, field: &str) -> String {
    let words: Vec<&str> = field.split('_').filter(|w| !w.is_empty()).collect();
    let cap = |w: &str| {
        let mut c = w.chars();
        c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
    };
    match rule {
        "lowercase" => field.to_lowercase(),
        "UPPERCASE" => field.to_uppercase(),
        "PascalCase" => words.iter().map(|w| cap(w)).collect(),
        "camelCase" => words.iter().enumerate().map(|(i, w)| if i == 0 { w.to_string() } else { cap(w) }).collect(),
        "SCREAMING_SNAKE_CASE" => field.to_uppercase(),
        "kebab-case" => field.replace('_', "-"),
        "SCREAMING-KEBAB-CASE" => field.replace('_', "-").to_uppercase(),
        _ => field.to_string(),
    }
}

/// `T` if `ty` is `Name<T>` for the last path segment `name`.
fn generic_of(ty: &Type, name: &str) -> Option<Type> {
    let Type::Path(p) = ty else { return None };
    let seg = p.path.segments.last()?;
    if seg.ident != name {
        return None;
    }
    let PathArguments::AngleBracketed(args) = &seg.arguments else { return None };
    match args.args.first()? {
        GenericArgument::Type(t) => Some(t.clone()),
        _ => None,
    }
}

fn is_named(ty: &Type, name: &str) -> bool {
    matches!(ty, Type::Path(p) if p.path.segments.last().is_some_and(|s| s.ident == name))
}

/// The shape of a type, found through `Describe` (JSON if it has none).
fn probe(ty: &Type) -> proc_macro2::TokenStream {
    let db = db_path();
    quote!((&&#db::pure::fields::probe::Probe::<#ty>::new()).shape())
}

/// The shape of a `#[blob]` field: `Blob`, or an `Option` of it; anything else (a `Vec` of
/// them, say) is JSON.
fn blob_shape(ty: &Type) -> proc_macro2::TokenStream {
    let db = db_path();
    if let Some(inner) = generic_of(ty, "Option") {
        let s = blob_shape(&inner);
        return quote!(#db::Shape::Option(::std::boxed::Box::new(#s)));
    }
    if is_named(ty, "Blob") {
        return quote!(#db::Shape::Blob);
    }
    quote!(#db::Shape::Json)
}

/// `#[sql(..)]` on a field: `(MariaDB type, PostgreSQL type)`.
fn sql_hints(a: &syn::Attribute) -> syn::Result<(Option<String>, Option<String>)> {
    let (mut mariadb, mut postgres) = (None, None);
    a.parse_nested_meta(|m| {
        if m.path.is_ident("mariadb_type") {
            mariadb = Some(m.value()?.parse::<syn::LitStr>()?.value());
        } else if m.path.is_ident("postgres_type") {
            postgres = Some(m.value()?.parse::<syn::LitStr>()?.value());
        } else {
            return Err(m.error("expected `mariadb_type = \"..\"` or `postgres_type = \"..\"`"));
        }
        Ok(())
    })?;
    Ok((mariadb, postgres))
}

fn expand(attr: proc_macro2::TokenStream, item: proc_macro2::TokenStream) -> syn::Result<proc_macro2::TokenStream> {
    // The arguments: table_id, version, encoding, name, crate.
    let args = Punctuated::<Meta, Token![,]>::parse_terminated.parse2(attr)?;
    let (mut id, mut version, mut encoding, mut name, mut krate_path) = (None, None, None::<String>, None::<String>, None::<syn::Path>);
    let mut model_indexes: Vec<(IndexArgs, syn::MetaList)> = Vec::new();
    let mut model_sums: Vec<(SumArgs, syn::MetaList)> = Vec::new();
    for arg in args {
        if let Meta::List(list) = &arg
            && list.path.is_ident("sum")
        {
            let mut sum = SumArgs::default();
            list.parse_args_with(syn::meta::parser(|m| sum.arg(m, true)))?;
            model_sums.push((sum, list.clone()));
            continue;
        }
        if let Meta::List(list) = &arg
            && list.path.is_ident("index")
        {
            let mut index = IndexArgs::default();
            list.parse_args_with(syn::meta::parser(|m| index.arg(m, true)))?;
            model_indexes.push((index, list.clone()));
            continue;
        }
        let Meta::NameValue(nv) = &arg else {
            return Err(syn::Error::new_spanned(arg, "expected `table_id = ..`, `version = ..`, `encoding = \"..\"`, `name = \"..\"`, `index(..)`, `sum(..)` or `crate = \"..\"`"));
        };
        let key = nv.path.get_ident().map(|i| i.to_string()).unwrap_or_default();
        let Expr::Lit(ExprLit { lit, .. }) = &nv.value else { return Err(syn::Error::new_spanned(&nv.value, "expected a literal")) };
        match (key.as_str(), lit) {
            ("table_id", Lit::Int(i)) => id = Some(i.base10_parse::<u32>()?),
            ("version", Lit::Int(i)) => version = Some(i.base10_parse::<u32>()?),
            ("encoding", Lit::Str(s)) if s.value() == "json" || s.value() == "postcard" => encoding = Some(s.value()),
            ("encoding", _) => return Err(syn::Error::new_spanned(lit, "encoding is \"json\" or \"postcard\"")),
            ("name", Lit::Str(s)) => name = Some(s.value()),
            ("crate", Lit::Str(s)) => krate_path = Some(s.parse()?),
            _ => return Err(syn::Error::new_spanned(&nv.path, "unknown argument, or the wrong kind of value")),
        }
    }
    let id = id.ok_or_else(|| syn::Error::new(Span::call_site(), "#[haplak_db::model] needs `table_id = ..`"))?;
    let version = version.ok_or_else(|| syn::Error::new(Span::call_site(), "#[haplak_db::model] needs `version = ..`"))?;
    // Where haplak-db's items are, for this expansion's helpers too.
    let db = match krate_path {
        Some(path) => quote!(#path),
        None => found_path(),
    };
    DB_PATH.with(|p| *p.borrow_mut() = Some(db.clone()));

    let mut input: DeriveInput = syn::parse2(item)?;
    if !input.generics.params.is_empty() {
        return Err(syn::Error::new_spanned(&input.generics, "a model cannot be generic"));
    }
    let ident = input.ident.clone();
    let vis = input.vis.clone();
    let name = name.unwrap_or_else(|| ident.to_string());
    let Data::Struct(data) = &mut input.data else { return Err(syn::Error::new_spanned(&input.ident, "a model is a struct")) };
    let Fields::Named(fields) = &mut data.fields else { return Err(syn::Error::new_spanned(&input.ident, "a model's fields are named")) };

    let rule: Option<String> = serde_items(&input.attrs).iter().find(|m| m.path().is_ident("rename_all")).and_then(serialize_name);
    let mut primary: Vec<(Ident, Type)> = Vec::new();
    let mut serial = false;
    let mut secondaries: Vec<IndexAttr> = Vec::new();
    let mut deadlines: Vec<String> = Vec::new();
    let mut untyped = Untyped::default();
    let mut blobs: Vec<Ident> = Vec::new();
    let mut described: Vec<Described> = Vec::new();
    let mut walked: Vec<(Ident, Type)> = Vec::new();
    let mut top_refs: Vec<TopRef> = Vec::new();
    let mut sums: Vec<SumAttr> = Vec::new();
    for field in fields.named.iter_mut() {
        let fident = field.ident.clone().expect("named");
        let serde = serde_field(&field.attrs);
        let (mut is_primary, mut index, mut is_blob) = (false, None::<String>, false);
        let (mut mariadb_type, mut postgres_type) = (None, None);
        let mut deadline = false;
        untyped.check(field);
        let (mut export_skip, mut secret) = (false, false);
        let mut reference: Option<(String, syn::Attribute)> = None;
        let mut keep = Vec::new();
        for a in field.attrs.drain(..) {
            if a.path().is_ident("sql") {
                (mariadb_type, postgres_type) = sql_hints(&a)?;
                continue;
            }
            if a.path().is_ident("export") {
                a.parse_nested_meta(|m| if m.path.is_ident("skip") { Ok(()) } else { Err(m.error("expected #[export(skip)]")) })?;
                export_skip = true;
                continue;
            }
            if a.path().is_ident("secret") {
                a.meta.require_path_only()?;
                secret = true;
                continue;
            }
            if a.path().is_ident("reference") {
                let mut on_delete = None;
                a.parse_nested_meta(|m| {
                    if m.path.is_ident("on_delete") {
                        let v = m.value()?.parse::<syn::LitStr>()?;
                        match v.value().as_str() {
                            "restrict" | "set_null" | "cascade" => on_delete = Some(v.value()),
                            _ => return Err(syn::Error::new_spanned(v, "on_delete is \"restrict\", \"set_null\" or \"cascade\" (as SQL's ON DELETE RESTRICT, SET NULL and CASCADE)")),
                        }
                        Ok(())
                    } else {
                        Err(m.error("expected `on_delete = \"restrict\"`, `\"set_null\"` or `\"cascade\"`"))
                    }
                })?;
                let on_delete = on_delete.ok_or_else(|| syn::Error::new_spanned(&a, "expected #[reference(on_delete = \"..\")]: \"restrict\", \"set_null\" or \"cascade\""))?;
                reference = Some((on_delete, a));
                continue;
            }
            if a.path().is_ident("deadline") {
                if !matches!(a.meta, Meta::Path(_)) {
                    return Err(syn::Error::new_spanned(&a, "expected #[deadline]"));
                }
                let (ty, optional) = match option_inner(&field.ty) {
                    Some(t) => (t, true),
                    None => (field.ty.clone(), false),
                };
                if !is_named(&ty, "ClusterTime") {
                    return Err(syn::Error::new_spanned(&field.ty, "a deadline is a ClusterTime, or an Option<ClusterTime> (None: no deadline)"));
                }
                index = Some(fident.to_string());
                deadline = true;
                deadlines.push(fident.to_string());
                secondaries.push(IndexAttr { name: fident.to_string(), constant: fident.clone(), ty, unique: false, optional, over: Over::Field(fident.clone()) });
                continue;
            }
            if a.path().is_ident("primary_key") {
                if find_type(&field.ty, &|n| n == "AgreedTime").is_some() {
                    return Err(syn::Error::new_spanned(&field.ty, "an AgreedTime can't be a primary key: two writes agreed together have the same one"));
                }
                is_primary = true;
                if serial {
                    return Err(syn::Error::new_spanned(&a, "a serial key is the model's only #[primary_key]"));
                }
                if let Meta::List(_) = &a.meta {
                    if !primary.is_empty() {
                        return Err(syn::Error::new_spanned(&a, "a serial key is the model's only #[primary_key]"));
                    }
                    a.parse_nested_meta(|m| if m.path.is_ident("serial") { Ok(()) } else { Err(m.error("expected #[primary_key(serial)]")) })?;
                    if !is_named(&field.ty, "u64") {
                        return Err(syn::Error::new_spanned(&field.ty, "a serial key is a u64"));
                    }
                    serial = true;
                }
                primary.push((fident.clone(), field.ty.clone()));
            } else if a.path().is_ident("blob") {
                blobs.push(fident.clone());
                is_blob = true;
            } else if a.path().is_ident("at_least") || a.path().is_ident("at_most") {
                // A bound: the field is a sum of its own (each row's value, and the table's
                // total), which may never be less (or more) than the other model's sum for this
                // row. A field with one of each is one sum.
                let upper = a.path().is_ident("at_most");
                let expected = format!("expected #[at_{}(OtherModelSum::sum_by_reference)]: a sum grouped by a reference to this model", if upper { "most" } else { "least" });
                let bound: syn::Path = a.parse_args().map_err(|e| syn::Error::new(e.span(), expected))?;
                if option_inner(&field.ty).is_some() {
                    return Err(syn::Error::new_spanned(&field.ty, "a bounded field is a whole number, not an Option: every row has a value to compare"));
                }
                let mut s = field_sum(&fident, &field.ty, None, None)?;
                let other = sums.iter().position(|o: &SumAttr| o.name == s.name && if upper { o.at_least.is_some() && o.at_most.is_none() } else { o.at_most.is_some() && o.at_least.is_none() });
                if let Some(at) = other {
                    s = sums.remove(at);
                }
                *(if upper { &mut s.at_most } else { &mut s.at_least }) = Some(bound);
                sums.push(s);
            } else if a.path().is_ident("sum") {
                let mut args = SumArgs::default();
                if let Meta::List(_) = &a.meta {
                    a.parse_nested_meta(|m| args.arg(m, false))?;
                }
                sums.push(field_sum(&fident, &field.ty, args.by, args.name)?);
            } else if a.path().is_ident("index") {
                let mut args = IndexArgs::default();
                if let Meta::List(_) = &a.meta {
                    a.parse_nested_meta(|m| args.arg(m, false))?;
                }
                let IndexArgs { unique, optional, name, by, key, .. } = args;
                if by.is_none() && let Some(key) = key {
                    return Err(syn::Error::new_spanned(key, "`key` is the type `by` returns: a field's own index has the field's"));
                }
                if unique && find_type(&field.ty, &|n| n == "AgreedTime").is_some() {
                    return Err(syn::Error::new_spanned(&field.ty, "an AgreedTime can't have a unique index: two writes agreed together have the same one"));
                }
                let ty = if optional {
                    option_inner(&field.ty).ok_or_else(|| syn::Error::new_spanned(&field.ty, "an optional index is on an Option<T>"))?
                } else {
                    field.ty.clone()
                };
                let constant = name.unwrap_or_else(|| fident.clone());
                let (ty, over) = match by {
                    Some(by) => (key.unwrap_or(ty), Over::By(by, Some(fident.clone()))),
                    None => {
                        // The field's own index, for tools that map indexes to columns.
                        index = Some(constant.to_string());
                        (ty, Over::Field(fident.clone()))
                    }
                };
                secondaries.push(IndexAttr { name: constant.to_string(), constant, ty, unique, optional, over });
            } else {
                keep.push(a);
            }
        }
        field.attrs = keep;
        if deadline && secondaries.iter().filter(|s| matches!(&s.over, Over::Field(f) if *f == fident)).count() > 1 {
            return Err(syn::Error::new_spanned(&fident, "#[deadline] is an index already: leave out the #[index]"));
        }
        // A top-level `Ref` (or `Option` of one): checked with no attribute.
        let optional_ref = option_inner(&field.ty).filter(|t| is_named(t, "Ref"));
        let top = if is_named(&field.ty, "Ref") { Some((field.ty.clone(), false)) } else { optional_ref.map(|t| (t, true)) };
        match (top, reference) {
            (Some((ty, optional)), over) => {
                let on_delete = match over {
                    Some((d, a)) if d == "set_null" && !optional => {
                        return Err(syn::Error::new_spanned(a, "on_delete = \"set_null\" sets the reference to None: it needs an Option<Ref<M>> (which is set to null by default)"));
                    }
                    Some((d, _)) => d,
                    None if optional => "set_null".to_string(),
                    None => "restrict".to_string(),
                };
                top_refs.push(TopRef { field: fident.clone(), ty, on_delete });
                // Its index, for tools that map indexes to columns (a SQL foreign key).
                let raw = fident.to_string();
                index = Some(raw.strip_prefix("r#").unwrap_or(&raw).to_string());
            }
            (None, Some((_, a))) => {
                return Err(syn::Error::new_spanned(a, "#[reference(..)] is for a field of type Ref<M> or Option<Ref<M>>: an Id<M> is never checked"));
            }
            (None, None) => {}
        }
        if serde.skip {
            continue;
        }
        walked.push((fident.clone(), field.ty.clone()));
        let raw = fident.to_string();
        let raw = raw.strip_prefix("r#").unwrap_or(&raw).to_string();
        let name = serde.rename.clone().unwrap_or_else(|| rule.as_deref().map_or(raw.clone(), |r| rename_all(r, &raw)));
        let ty = &field.ty;
        let shape = if serde.flatten || serde.custom {
            quote!(#db::Shape::Json)
        } else if is_blob {
            blob_shape(ty)
        } else {
            probe(ty)
        };
        let rust_name = (raw != name).then(|| raw.clone());
        described.push(Described { name, rust_name, shape, primary: is_primary, serial: is_primary && serial, index, flatten: serde.flatten, mariadb_type, postgres_type, export_skip, secret });
    }
    if primary.is_empty() {
        return Err(syn::Error::new_spanned(&ident, "a model needs a #[primary_key] field"));
    }
    // One key field: its own type. Several: the tuple of them in order. Each is as it is looked
    // up, so a `Ref<M>` field is an `Id<M>` in the key (looked up from outside, unchecked).
    let part = |(f, ty): &(Ident, Type)| match generic_of(ty, "Ref") {
        Some(to) => (quote!(#db::Id<#to>), quote!(::core::clone::Clone::clone(#db::Ref::id(&self.#f)))),
        None => (quote!(#ty), quote!(::core::clone::Clone::clone(&self.#f))),
    };
    let (pk_ty, pk_value) = match primary.as_slice() {
        [one] => part(one),
        several => {
            for (f, ty) in several {
                if option_inner(ty).is_some() {
                    return Err(syn::Error::new_spanned(ty, format!("{f} is part of the primary key, so it can't be an Option: every row has the whole key")));
                }
            }
            let (types, values): (Vec<_>, Vec<_>) = several.iter().map(part).unzip();
            (quote!((#(#types,)*)), quote!((#(#values,)*)))
        }
    };
    let pks: Vec<Ident> = primary.iter().map(|(f, _)| f.clone()).collect();

    let encoding = match encoding.as_deref() {
        Some("postcard") => quote!(#db::Encoding::Postcard),
        _ => quote!(#db::Encoding::Json),
    };
    let types: Vec<(Ident, Type)> = fields.named.iter().map(|f| (f.ident.clone().expect("named"), f.ty.clone())).collect();
    for (args, at) in model_indexes {
        secondaries.push(model_index(args, &at, &types)?);
    }
    for (i, s) in secondaries.iter().enumerate() {
        // A field's own index may be its reference's too (it is the same index).
        let own = matches!(&s.over, Over::Field(f) if *f == s.constant);
        if secondaries[..i].iter().any(|t| t.name == s.name) || (!own && top_refs.iter().any(|r| plain(&r.field) == s.name)) {
            return Err(syn::Error::new_spanned(&s.constant, format!("two indexes are called {:?}: give one a `name = \"..\"`", s.name)));
        }
    }
    for (args, at) in model_sums {
        sums.push(model_sum(args, &at, &types)?);
    }
    // Each sum's group type: its index's key, looked up as the index is.
    let mut sum_groups: Vec<proc_macro2::TokenStream> = Vec::new();
    for (i, s) in sums.iter().enumerate() {
        if sums[..i].iter().any(|t| t.name == s.name) {
            return Err(syn::Error::new_spanned(&s.constant, format!("two sums are called {:?}: give one a `name = \"..\"`", s.name)));
        }
        sum_groups.push(match &s.by {
            None => quote!(()),
            Some(by) => {
                let n = plain(by);
                match (secondaries.iter().find(|x| x.name == n), top_refs.iter().find(|r| plain(&r.field) == n)) {
                    (Some(x), _) => lookup_type(&x.ty, &db),
                    (None, Some(r)) => {
                        let ty = &r.ty;
                        quote!(#ty)
                    }
                    (None, None) => return Err(syn::Error::new_spanned(by, format!("a sum is grouped by one of the model's indexes, and it has none called {n:?}"))),
                }
            }
        });
    }
    let pushes = secondaries.iter().map(|s| {
        let (n, ty) = (&s.name, &s.ty);
        let some = quote!(::core::option::Option::Some);
        let push = |k: proc_macro2::TokenStream| quote!(keys.push(#db::IndexKey { index: #n.to_string(), key: #db::ToKey::to_key(#k) }););
        match &s.over {
            Over::Field(f) if s.optional => {
                let push = push(quote!(k));
                quote!(if let #some(k) = &self.#f { #push })
            }
            Over::Field(f) => push(quote!(&self.#f)),
            Over::Fields(parts) => {
                let names: Vec<Ident> = (0..parts.len()).map(|i| format_ident!("k{}", i)).collect();
                let patterns = parts.iter().zip(&names).map(|((_, optional), k)| if *optional { quote!(#some(#k)) } else { quote!(#k) });
                let values = parts.iter().map(|(f, _)| quote!(&self.#f));
                let push = push(quote!(&(#(#names),*)));
                if s.optional {
                    quote!(if let (#(#patterns),*) = (#(#values),*) { #push })
                } else {
                    quote!({ let (#(#patterns),*) = (#(#values),*); #push })
                }
            }
            // The types are written out, so that a function returning another is an error here.
            Over::By(by, Some(f)) => {
                let push = push(quote!(&k));
                if s.optional {
                    quote!(if let #some(v) = &self.#f { let k: #ty = #by(v); #push })
                } else {
                    quote!({ let k: #ty = #by(&self.#f); #push })
                }
            }
            Over::By(by, None) => {
                let push = push(quote!(&k));
                if s.optional {
                    quote! {{
                        let k: ::core::option::Option<#ty> = #by(self);
                        if let #some(k) = k { #push }
                    }}
                } else {
                    quote!({ let k: #ty = #by(self); #push })
                }
            }
        }
    });
    let index_list = secondaries.iter().map(|s| {
        let (n, u) = (&s.name, s.unique);
        quote!((#n, #u))
    });
    // Described for tools: the fields by the names serde gives them.
    let serde_name = |f: &Ident| -> String {
        let of = walked.iter().position(|(w, _)| w == f);
        of.map_or_else(|| plain(f), |i| described[i].name.clone())
    };
    let index_infos: Vec<proc_macro2::TokenStream> = secondaries
        .iter()
        .map(|s| {
            let (n, unique, shape) = (&s.name, s.unique, probe(&s.ty));
            let (over, by): (Vec<String>, Option<String>) = match &s.over {
                Over::Field(f) => (vec![serde_name(f)], None),
                Over::Fields(parts) => (parts.iter().map(|(f, _)| serde_name(f)).collect(), None),
                Over::By(by, f) => (f.iter().map(&serde_name).collect(), Some(quote!(#by).to_string().replace(' ', ""))),
            };
            let by = match by {
                Some(by) => quote!(::core::option::Option::Some(::std::string::String::from(#by))),
                None => quote!(::core::option::Option::None),
            };
            quote!(#db::IndexInfo { name: #n.to_string(), unique: #unique, fields: ::std::vec![#(#over.to_string()),*], by: #by, key: #shape })
        })
        .chain(top_refs.iter().filter(|r| !secondaries.iter().any(|s| s.name == plain(&r.field))).map(|r| {
            let (n, field, shape) = (plain(&r.field), serde_name(&r.field), probe(&r.ty));
            quote!(#db::IndexInfo { name: #n.to_string(), unique: false, fields: ::std::vec![#field.to_string()], by: ::core::option::Option::None, key: #shape })
        }))
        .collect();
    // Every field's references, through `References` (none for a type without it).
    let path = |f: &Ident| {
        let raw = f.to_string();
        raw.strip_prefix("r#").unwrap_or(&raw).to_string()
    };
    let ref_defs = walked.iter().map(|(f, ty)| {
        let p = path(f);
        quote!((&&#db::reference_probe::RefProbe::<#ty>::new()).ref_defs(#p, &mut out);)
    });
    let ref_keys = walked.iter().map(|(f, ty)| {
        let p = path(f);
        quote!((&&#db::reference_probe::RefProbe::<#ty>::new()).ref_keys(&self.#f, #p, &mut out);)
    });
    let clearing = top_refs.iter().filter(|r| r.on_delete == "set_null").map(|r| path(&r.field));
    let cascading = top_refs.iter().filter(|r| r.on_delete == "cascade").map(|r| path(&r.field));
    let refusing = top_refs.iter().filter(|r| r.on_delete == "restrict").map(|r| path(&r.field));
    // Checked at compile time: each top-level reference names a model.
    let targets = top_refs.iter().map(|r| {
        let ty = &r.ty;
        quote!(let _ = <<#ty as #db::RefTarget>::Model as #db::Model>::TABLE_ID;)
    });
    let clears = top_refs.iter().filter(|r| r.on_delete == "set_null").map(|r| {
        let (f, n) = (&r.field, path(&r.field));
        quote!(#n => { self.#f = ::core::option::Option::None; true })
    });
    let reference_fns = quote! {
        // `&&RefProbe` picks `References` or none (autoref specialisation).
        #[allow(clippy::needless_borrow)]
        fn references() -> ::std::vec::Vec<#db::RefDef> {
            #[allow(unused_imports)]
            use #db::reference_probe::{NoRefs as _, Refers as _};
            #(#targets)*
            let mut out = ::std::vec::Vec::new();
            #(#ref_defs)*
            for r in out.iter_mut() {
                match r.index.as_str() {
                    #(#clearing => r.on_delete = #db::OnDelete::SetNull,)*
                    #(#cascading => r.on_delete = #db::OnDelete::Cascade,)*
                    #(#refusing => r.on_delete = #db::OnDelete::Restrict,)*
                    _ => {}
                }
            }
            out
        }

        #[allow(clippy::needless_borrow)]
        fn reference_keys(&self) -> ::std::vec::Vec<#db::IndexKey> {
            #[allow(unused_imports)]
            use #db::reference_probe::{NoRefs as _, Refers as _};
            let mut out = ::std::vec::Vec::new();
            #(#ref_keys)*
            out
        }

        fn clear_reference(&mut self, index: &str) -> bool {
            match index {
                #(#clears)*
                _ => false,
            }
        }
    };
    let blob_items = blobs.iter().map(|f| quote!(#db::BlobField::new_items(&self.#f, &mut out);));
    let blob_commitments = blobs.iter().map(|f| quote!(#db::BlobField::commitments(&self.#f, &mut out);));
    let blob_fns = if blobs.is_empty() {
        quote!()
    } else {
        quote! {
            fn blob_items(&self) -> ::std::vec::Vec<#db::haplak_consensus::Item> {
                let mut out = ::std::vec::Vec::new();
                #(#blob_items)*
                out
            }

            fn blob_commitments(&self) -> ::std::vec::Vec<#db::haplak_consensus::Commitment> {
                let mut out = ::std::vec::Vec::new();
                #(#blob_commitments)*
                out
            }
        }
    };
    let field_defs = described.iter().map(|d| {
        let (name, shape, primary, serial, flatten, export_skip, secret) = (&d.name, &d.shape, d.primary, d.serial, d.flatten, d.export_skip, d.secret);
        let opt = |o: &Option<String>| match o {
            Some(s) => quote!(::core::option::Option::Some(::std::string::String::from(#s))),
            None => quote!(::core::option::Option::None),
        };
        let (index, mariadb, postgres, rust_name) = (opt(&d.index), opt(&d.mariadb_type), opt(&d.postgres_type), opt(&d.rust_name));
        quote! {{
            let mut f = #db::FieldDef::new(#name, #shape);
            f.primary = #primary;
            f.serial = #serial;
            f.index = #index;
            f.flatten = #flatten;
            f.mariadb_type = #mariadb;
            f.postgres_type = #postgres;
            f.export_skip = #export_skip;
            f.secret = #secret;
            f.rust_name = #rust_name;
            f
        }}
    });
    let key_ident = format_ident!("{}Index", ident);
    let mut key_consts: Vec<proc_macro2::TokenStream> = secondaries
        .iter()
        .map(|s| {
            let (f, n, ty) = (&s.constant, &s.name, lookup_type(&s.ty, &db));
            quote!(pub const #f: #db::Index<#ident, #ty> = #db::Index::new(#n);)
        })
        .collect();
    // A top-level reference is indexed whether or not it says #[index].
    for r in top_refs.iter().filter(|r| !secondaries.iter().any(|s| s.constant == r.field)) {
        let (f, ty, n) = (&r.field, &r.ty, path(&r.field));
        key_consts.push(quote!(pub const #f: #db::Index<#ident, #ty> = #db::Index::new(#n);));
    }
    // The same, on the model itself, for `query!`, which knows only the model's path.
    let query_consts = secondaries
        .iter()
        .map(|s| (s.name.clone(), lookup_type(&s.ty, &db)))
        .chain(top_refs.iter().filter(|r| !secondaries.iter().any(|s| s.constant == r.field)).map(|r| { let ty = &r.ty; (path(&r.field), quote!(#ty)) }))
        .map(|(n, ty)| {
            let f = described::query_const(&n);
            quote!(#vis const #f: #db::Index<#ident, #ty> = #db::Index::new(#n);)
        });
    let query_consts = quote! {
        #[doc(hidden)]
        #[allow(non_upper_case_globals, dead_code)]
        impl #ident {
            #(#query_consts)*
        }
    };
    let key_type = if key_consts.is_empty() {
        quote!()
    } else {
        let doc = format!("The indexes of [`{ident}`], for `get_by`, `all_by` and `range_by`.");
        quote! {
            #[doc = #doc]
            #vis struct #key_ident;
            #[allow(non_upper_case_globals)]
            impl #key_ident {
                #(#key_consts)*
            }
        }
    };

    let some_str = |s: Option<String>| match s {
        Some(s) => quote!(::core::option::Option::Some(::std::string::String::from(#s))),
        None => quote!(::core::option::Option::None),
    };
    let sum_defs = sums.iter().map(|s| {
        let n = &s.name;
        let by = some_str(s.by.as_ref().map(plain));
        // What it adds up, if it isn't named after it (as an index's `over`: not the
        // function's name, as renaming that changes no value).
        let over = some_str(match &s.value {
            SumValue::Field(f, _) => {
                let after = plain(f);
                let named_after = *n == after || s.by.as_ref().is_some_and(|by| *n == format!("{after}_by_{}", plain(by)));
                (!named_after).then(|| serde_name(f))
            }
            SumValue::By(_) => Some("by(row)".to_string()),
        });
        let of = format_ident!("{}", s.of.to_uppercase());
        // The other sum, checked to be grouped by a reference to this model.
        let bound = |to: &Option<syn::Path>| match to {
            Some(path) => quote!(::core::option::Option::Some(#db::bound_of::<#ident, _, _>(#path))),
            None => quote!(::core::option::Option::None),
        };
        let (at_least, at_most) = (bound(&s.at_least), bound(&s.at_most));
        quote!((::std::string::String::from(#n), #db::SumDef { by: #by, over: #over, building: false, of: #db::IntType::#of, at_least: #at_least, at_most: #at_most }))
    });
    let sum_values = sums.iter().map(|s| {
        let n = &s.name;
        let value = match &s.value {
            SumValue::Field(f, false) => quote!(#db::Amount::from(self.#f)),
            SumValue::Field(f, true) => quote!(self.#f.map_or(#db::Amount::ZERO, #db::Amount::from)),
            // The type is written out, so that a function returning another is an error here.
            SumValue::By(path) => quote!({ let v: i64 = #path(self); #db::Amount::from(v) }),
        };
        quote!(out.insert(::std::string::String::from(#n), #value);)
    });
    let sum_fns = if sums.is_empty() {
        quote!()
    } else {
        quote! {
            fn sum_defs() -> ::std::vec::Vec<(::std::string::String, #db::SumDef)> {
                ::std::vec![#(#sum_defs),*]
            }

            fn sum_values(&self) -> ::std::collections::BTreeMap<::std::string::String, #db::Amount> {
                let mut out = ::std::collections::BTreeMap::new();
                #(#sum_values)*
                out
            }
        }
    };
    let sum_ident = format_ident!("{}Sum", ident);
    let sum_type = if sums.is_empty() {
        quote!()
    } else {
        let consts = sums.iter().zip(&sum_groups).map(|(s, g)| {
            let (c, n) = (&s.constant, &s.name);
            let by = match &s.by {
                Some(by) => {
                    let by = plain(by);
                    quote!(::core::option::Option::Some(#by))
                }
                None => quote!(::core::option::Option::None),
            };
            let total = format_ident!("{}", s.total);
            let q = described::query_sum_const(n);
            (quote!(pub const #c: #db::Sum<#ident, #g, #total> = #db::Sum::new(#n, #by);), quote!(#vis const #q: #db::Sum<#ident, #g, #total> = #db::Sum::new(#n, #by);))
        });
        let (consts, query_consts): (Vec<_>, Vec<_>) = consts.unzip();
        let doc = format!("The sums of [`{ident}`], for `sum` and `sum_by`.");
        quote! {
            #[doc = #doc]
            #vis struct #sum_ident;
            #[allow(non_upper_case_globals)]
            impl #sum_ident {
                #(#consts)*
            }
            // The same, on the model itself, for `query!`, which knows only the model's path.
            #[doc(hidden)]
            #[allow(non_upper_case_globals, dead_code)]
            impl #ident {
                #(#query_consts)*
            }
        }
    };

    let serial_fn = if serial {
        quote! {
            fn serial_id(&self) -> ::core::option::Option<u64> {
                ::core::option::Option::Some(self.#(#pks)*)
            }
        }
    } else {
        quote!()
    };

    let untyped = untyped.errors();
    let hidden = described::hidden_macro(&described::Model {
        ident: &ident,
        vis: &vis,
        table_id: id,
        version,
        pks: &pks,
        pk_ty: &pk_ty,
        fields: &types,
        indexes: &secondaries,
        top_refs: &top_refs,
        sums: &sums,
        item: quote!(#input).to_string(),
    });
    Ok(quote! {
        #input
        #untyped
        #hidden

        impl #db::Model for #ident {
            const TABLE_ID: u32 = #id;
            const NAME: &'static str = #name;
            const VERSION: u32 = #version;
            const ENCODING: #db::Encoding = #encoding;
            type Key = #pk_ty;
            const SERIAL: bool = #serial;

            fn primary_key(&self) -> #pk_ty {
                #pk_value
            }

            #serial_fn

            fn index_keys(&self) -> ::std::vec::Vec<#db::IndexKey> {
                let mut keys = ::std::vec::Vec::new();
                #(#pushes)*
                // Each reference's entry, once (a field may also be an index, and a
                // basket may name a product twice).
                for ik in <Self as #db::Model>::reference_keys(self) {
                    if !keys.contains(&ik) {
                        keys.push(ik);
                    }
                }
                keys
            }

            fn indexes() -> &'static [(&'static str, bool)] {
                &[#(#index_list),*]
            }

            #[allow(clippy::needless_borrow)]
            fn index_infos() -> ::std::vec::Vec<#db::IndexInfo> {
                #[allow(unused_imports)]
                use #db::pure::fields::probe::{Described as _, Undescribed as _};
                ::std::vec![#(#index_infos),*]
            }

            fn deadlines() -> &'static [&'static str] {
                &[#(#deadlines),*]
            }

            // `&&Probe` picks `Describe` or the JSON fallback (autoref specialisation).
            #[allow(clippy::needless_borrow)]
            fn fields() -> #db::FieldsDef {
                #[allow(unused_imports)]
                use #db::pure::fields::probe::{Described as _, Undescribed as _};
                #db::FieldsDef { fields: ::std::vec![#(#field_defs),*] }
            }

            #blob_fns
            #reference_fns
            #sum_fns
        }

        #key_type
        #query_consts
        #sum_type
    })
}

/// `T`, if `ty` is `Option<T>`.
fn option_inner(ty: &Type) -> Option<Type> {
    let Type::Path(p) = ty else { return None };
    let seg = p.path.segments.last()?;
    if seg.ident != "Option" {
        return None;
    }
    let PathArguments::AngleBracketed(args) = &seg.arguments else { return None };
    match args.args.first()? {
        GenericArgument::Type(t) => Some(t.clone()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the macro says about a field, given as its attributes, name and type.
    fn refusal(field: proc_macro2::TokenStream) -> Option<String> {
        let item = quote!(struct Thing { #[primary_key] id: u64, #field });
        let out = match expand(quote!(table_id = 1, version = 1, crate = "haplak_db"), item.clone()) {
            Ok(out) => out.to_string(),
            Err(e) => return Some(e.to_string()),
        };
        // An embedded struct's fields are checked as a model's are (it has no indexes).
        let embedded = expand_embedded(quote!(crate = "haplak_db"), quote!(struct Thing { #field })).unwrap().to_string();
        let found = |out: &str| out.split("compile_error ! {").nth(1).map(|e| e.split('}').next().unwrap().trim().trim_matches('"').to_string());
        assert_eq!(found(&out), found(&embedded));
        assert!(out.contains("Model for Thing"), "the rest is there, so this is the only error");
        found(&out)
    }

    #[test]
    fn a_time_without_a_clock_is_refused() {
        for ty in ["SystemTime", "std::time::SystemTime", "Option<chrono::DateTime<Utc>>", "Vec<NaiveDateTime>", "jiff::Timestamp", "Zoned", "OffsetDateTime", "PrimitiveDateTime", "haplak::LocalTime", "(u8, Instant)"] {
            let ty: Type = syn::parse_str(ty).unwrap();
            let said = refusal(quote!(when: #ty)).unwrap_or_else(|| panic!("{} was let through", quote!(#ty)));
            assert!(said.contains("ClusterTime") && said.contains("AgreedTime"), "{said}");
        }
        for (name, ty) in [("changed_ms", "u64"), ("opened_at", "Option<i64>"), ("seen_secs", "u32"), ("t_us", "u128"), ("unix_timestamp", "i64"), ("timestamp", "u64"), ("at", "Vec<u64>")] {
            let (f, ty): (Ident, Type) = (format_ident!("{name}"), syn::parse_str(ty).unwrap());
            assert!(refusal(quote!(#f: #ty)).is_some_and(|e| e.contains("#[not_a_time]") && e.contains(name)), "{name}");
            assert_eq!(refusal(quote!(#[not_a_time] #f: #ty)), None, "{name}");
            assert_eq!(refusal(quote!(#[serde(skip)] #f: #ty)), None, "{name} isn't stored");
        }
    }

    #[test]
    fn what_is_not_a_time_is_left_alone() {
        for (name, ty) in [("at", "ClusterTime"), ("opened_at", "AgreedTime"), ("paid_at", "Option<ExternalTime>"), ("on_at", "Date"), ("items", "u64"), ("format", "u32"), ("looked_at", "String"), ("data", "Vec<u8>"), ("flat", "u64")] {
            let (f, ty): (Ident, Type) = (format_ident!("{name}"), syn::parse_str(ty).unwrap());
            assert_eq!(refusal(quote!(#f: #ty)), None, "{name}");
        }
    }

    #[test]
    fn a_key_of_several_fields_is_their_tuple_with_refs_as_ids() {
        let model = |item| expand(quote!(table_id = 1, version = 1, crate = "haplak_db"), item);
        let said = |item| model(item).expect_err("refused").to_string();
        let out = model(quote!(struct Line { #[primary_key] basket: Ref<Basket>, #[primary_key] product: Ref<Product>, quantity: u32 })).unwrap().to_string();
        assert!(out.contains("type Key = (haplak_db :: Id < Basket > , haplak_db :: Id < Product > ,)"), "{out}");
        let out = model(quote!(struct Content { #[primary_key] email: Ref<Email>, text: String })).unwrap().to_string();
        assert!(out.contains("type Key = haplak_db :: Id < Email > ;"), "a reference alone, likewise: {out}");
        assert!(said(quote!(struct T { #[primary_key(serial)] id: u64, #[primary_key] part: u8 })).contains("a serial key is the model's only #[primary_key]"));
        assert!(said(quote!(struct T { #[primary_key] part: u8, #[primary_key(serial)] id: u64 })).contains("a serial key is the model's only #[primary_key]"));
        assert!(said(quote!(struct T { #[primary_key] a: u8, #[primary_key] b: Option<u8> })).contains("can't be an Option"));
    }

    #[test]
    fn agreed_times_and_deadlines_have_rules_of_their_own() {
        let model = |item| expand(quote!(table_id = 1, version = 1, crate = "haplak_db"), item);
        let said = |item| model(item).expect_err("refused").to_string();
        assert!(said(quote!(struct T { #[primary_key] at: AgreedTime })).contains("primary key"));
        assert!(said(quote!(struct T { #[primary_key] id: u64, #[index(unique)] at: AgreedTime })).contains("unique"));
        assert!(said(quote!(struct T { #[primary_key] id: u64, #[deadline] at: AgreedTime })).contains("a deadline is a ClusterTime"));
        assert!(said(quote!(struct T { #[primary_key] id: u64, #[deadline] #[index] at: ClusterTime })).contains("already"));
        let out = model(quote!(struct T { #[primary_key] id: u64, #[index] made: AgreedTime, #[deadline] due: Option<ClusterTime> })).unwrap().to_string();
        assert!(out.contains("& [\"due\"]"), "{out}");
        assert!(out.contains("made : haplak_db :: Index < T , haplak_db :: ClusterTime >"), "looked up by a time anyone can make: {out}");
    }

    #[test]
    fn indexes_over_several_fields_or_a_function_are_checked() {
        let model = |args: proc_macro2::TokenStream, fields: proc_macro2::TokenStream| {
            let item = quote!(struct T { #[primary_key] id: u64, a: u32, b: Option<String>, at: AgreedTime, who: Ref<U>, #fields });
            expand(quote!(table_id = 1, version = 1, crate = "haplak_db", #args), item).map(|t| t.to_string()).map_err(|e| e.to_string())
        };
        let made = |args, fields| model(args, fields).unwrap();
        let refused = |args, fields, why: &str| {
            let e = model(args, fields).expect_err("refused");
            assert!(e.contains(why), "{e}");
        };
        let none = || quote!();
        let out = made(quote!(index(fields(who, at))), none());
        assert!(out.contains("who_at : haplak_db :: Index < T , (Ref < U > , haplak_db :: ClusterTime ,) >"), "{out}");
        assert!(made(quote!(index(fields(a, b), name = "ab", unique)), none()).contains("ab : haplak_db :: Index < T , (u32 , Option < String > ,) >"));
        assert!(made(quote!(index(fields(a, b), optional)), none()).contains("a_b : haplak_db :: Index < T , (u32 , String ,) >"));
        assert!(made(quote!(index(name = "n", by = T::n, key = u8)), none()).contains("n : haplak_db :: Index < T , u8 >"));
        assert!(made(none(), quote!(#[index(by = f)] c: String)).contains("c : haplak_db :: Index < T , String >"));
        assert!(made(none(), quote!(#[index] #[index(by = f, name = "c_f", key = u8)] c: String)).contains("c_f : haplak_db :: Index < T , u8 >"));

        refused(quote!(index(fields(a))), none(), "mark the field #[index]");
        refused(quote!(index(fields(a, nothing))), none(), "no such field");
        refused(quote!(index(fields(a, at), unique)), none(), "AgreedTime can't have a unique index");
        refused(quote!(index(fields(a, who), optional)), none(), "has an Option<T>");
        refused(quote!(index(by = T::n, key = u8)), none(), "needs a `name");
        refused(quote!(index(by = T::n, name = "n")), none(), "what type the function returns");
        refused(quote!(index(fields(a, b), key = u8)), none(), "`key` is the type");
        refused(quote!(index(fields(a, b), by = T::n)), none(), "not both");
        refused(quote!(index(fields(a, b)), index(fields(a, b), unique)), none(), "two indexes are called \"a_b\"");
        refused(quote!(index(fields(a, b), name = "who")), none(), "two indexes are called \"who\"");
        refused(none(), quote!(#[index] #[index(by = f)] c: String), "two indexes are called \"c\"");
        refused(none(), quote!(#[index(fields(a, b))] c: String), "on the model's line");
        refused(none(), quote!(#[index(key = u8)] c: String), "`key` is the type");
        refused(none(), quote!(#[reference(on_delete = "ignore")] c: Ref<U>), "\"cascade\"");
    }

    #[test]
    fn sums_add_up_whole_numbers_grouped_by_an_index() {
        let model = |args: proc_macro2::TokenStream, fields: proc_macro2::TokenStream| {
            let item = quote!(struct T { #[primary_key] id: u64, #[index] day: u32, who: Ref<U>, #fields });
            expand(quote!(table_id = 1, version = 1, crate = "haplak_db", #args), item).map(|t| t.to_string()).map_err(|e| e.to_string())
        };
        let refused = |args, fields, why: &str| {
            let e = model(args, fields).expect_err("refused");
            assert!(e.contains(why), "{e}");
        };
        let none = || quote!();
        for ty in ["i8", "i16", "i32", "i64", "u8", "u16", "u32", "u64", "Option<i64>", "Option<u16>"] {
            let ty: Type = syn::parse_str(ty).unwrap();
            assert!(model(none(), quote!(#[sum] n: #ty)).is_ok(), "{}", quote!(#ty));
        }
        let out = model(quote!(sum(of = n, by = who, name = "spent"), sum(value = T::net, name = "net")), quote!(#[sum] #[sum(by = day)] n: i64)).unwrap();
        assert!(out.contains("n : haplak_db :: Sum < T , () , i128 >"), "{out}");
        assert!(out.contains("n_by_day : haplak_db :: Sum < T , u32 , i128 >"), "{out}");
        assert!(out.contains("spent : haplak_db :: Sum < T , Ref < U > , i128 >"), "{out}");
        assert!(out.contains("net : haplak_db :: Sum < T , () , i128 >"), "{out}");
        assert!(out.contains("of : haplak_db :: IntType :: I64"), "{out}");
        // 64 bits for 8 and 16, and 128 for 32 and 64, of the same signedness.
        for (field, total) in [("Option<u8>", "u64"), ("u16", "u64"), ("u32", "u128"), ("u64", "u128"), ("i8", "i64"), ("i16", "i64"), ("i32", "i128"), ("i64", "i128")] {
            let field: Type = syn::parse_str(field).unwrap();
            let out = model(none(), quote!(#[sum] n: #field)).unwrap();
            assert!(out.contains(&format!("n : haplak_db :: Sum < T , () , {total} >")), "{out}");
        }

        refused(none(), quote!(#[sum] n: usize), "not a usize");
        // Nothing is wider than 128 bits, for a total to be. A bounded field is a sum too.
        refused(none(), quote!(#[sum] n: u128), "not a u128");
        refused(none(), quote!(#[sum] n: Option<i128>), "not an i128");
        refused(none(), quote!(#[at_least(LineSum::n_by_t)] n: u128), "not a u128");
        refused(none(), quote!(#[at_most(LineSum::n_by_t)] n: Option<i64>), "not an Option");
        refused(none(), quote!(#[at_most] n: i64), "expected #[at_most(");
        refused(none(), quote!(#[at_most(ASum::n)] #[at_most(BSum::n)] n: i64), "two sums are called \"n\"");
        // One of each is one sum, with both.
        for both in [quote!(#[at_least(ASum::n)] #[at_most(BSum::n)] n: i64), quote!(#[at_most(BSum::n)] #[at_least(ASum::n)] n: i64)] {
            let out = model(none(), both).unwrap();
            assert!(out.contains("bound_of :: < T , _ , _ > (ASum :: n)") && out.contains("bound_of :: < T , _ , _ > (BSum :: n)"), "{out}");
        }
        refused(none(), quote!(#[sum] n: f64), "floats");
        refused(none(), quote!(#[sum] n: String), "whole number");
        refused(none(), quote!(#[sum(by = colour)] n: i64), "none called \"colour\"");
        refused(none(), quote!(#[sum] #[sum(name = "n")] n: i64), "two sums are called \"n\"");
        refused(quote!(sum(value = T::net)), none(), "needs a `name");
        refused(quote!(sum(of = missing)), none(), "no such field");
        refused(quote!(sum(by = day)), none(), "say what the sum adds up");
    }
}
