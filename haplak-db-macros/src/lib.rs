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
//!     #[sql(timestamp_ms)]                           // a time, to tools that export it
//!     opened_at_ms: u64,
//! }
//! ```
//!
//! It also describes the fields (`Model::fields`), for tools that turn rows into typed
//! columns: each field's serde name (after `rename` and `rename_all`) and shape, found
//! through `haplak_db::Describe` (anything else is JSON), and its `#[sql(..)]` hints:
//! `timestamp_ms` or `timestamp_s` (an integer that is a time), `mariadb_type = ".."` and
//! `postgres_type = ".."` (a column type). The `#[sql(..)]` attributes are removed from the
//! struct.
//!
//! Every `Ref<M>` a row holds is a checked reference, found through `haplak_db::References`
//! (at any depth, through `Option`s, `Vec`s and `#[haplak_db::embedded]` structs) and indexed
//! under its path (`branch`, `cards.issuer`). Deleting the row it names is refused, and every
//! node refuses a transaction that would leave it naming a row that doesn't exist. A top-level
//! `Option<Ref<M>>` is set to `None` instead (`"set_null"`), unless it says
//! `#[reference(on_delete = "restrict")]`. A top-level reference gets a key constant
//! (`AccountIndex::branch`) whether or not it is also a `#[index]`.
//!
//! It implements `haplak_db::Model` and generates `AccountIndex`, with one constant per
//! index (`AccountIndex::email`, a `haplak_db::Index<Account, String>`), for
//! `tx.get_by(AccountIndex::email, "ann@example.com")`. The `#[primary_key]` and
//! `#[index]` markers are removed from the struct.
//!
//! The generated code names haplak-db's items through `::haplak_db` when the calling
//! crate depends on haplak-db, or `::haplak::db` when it depends only on haplak (found
//! from its `Cargo.toml`). An app that reaches haplak-db some other way (re-exporting
//! haplak under another name, say) says where: `crate = "my_reexport::db"`, as serde's
//! `#[serde(crate = "..")]`.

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

#[proc_macro_attribute]
pub fn model(attr: TokenStream, item: TokenStream) -> TokenStream {
    match expand(attr.into(), item.into()) {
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
    let input: DeriveInput = syn::parse2(item)?;
    if !input.generics.params.is_empty() {
        return Err(syn::Error::new_spanned(&input.generics, "a #[haplak_db::embedded] struct cannot be generic"));
    }
    let Data::Struct(data) = &input.data else { return Err(syn::Error::new_spanned(&input.ident, "#[haplak_db::embedded] is for a struct")) };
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
    Ok(quote! {
        #input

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

struct IndexAttr {
    field: Ident,
    ty: Type,
    unique: bool,
    optional: bool,
}

/// A top-level field that is a `Ref<M>` or an `Option<Ref<M>>`.
struct TopRef {
    field: Ident,
    /// `Ref<M>` itself (the `Option` taken off).
    ty: Type,
    /// `"restrict"` or `"set_null"`: an `Option` is set to null unless `#[reference(on_delete = "restrict")]`.
    on_delete: String,
}

/// What `fields()` says about one field.
struct Described {
    name: String,
    shape: proc_macro2::TokenStream,
    primary: bool,
    serial: bool,
    index: Option<String>,
    flatten: bool,
    mariadb_type: Option<String>,
    postgres_type: Option<String>,
    export_skip: bool,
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
    quote!((&&#db::core::fields::probe::Probe::<#ty>::new()).shape())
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

/// `#[sql(..)]` on a field: `(time representation, MariaDB type, PostgreSQL type)`.
fn sql_hints(a: &syn::Attribute) -> syn::Result<(Option<proc_macro2::TokenStream>, Option<String>, Option<String>)> {
    let db = db_path();
    let (mut time, mut mariadb, mut postgres) = (None, None, None);
    a.parse_nested_meta(|m| {
        if m.path.is_ident("timestamp_ms") {
            time = Some(quote!(#db::TimeRepr::EpochMs));
        } else if m.path.is_ident("timestamp_s") {
            time = Some(quote!(#db::TimeRepr::EpochS));
        } else if m.path.is_ident("mariadb_type") {
            mariadb = Some(m.value()?.parse::<syn::LitStr>()?.value());
        } else if m.path.is_ident("postgres_type") {
            postgres = Some(m.value()?.parse::<syn::LitStr>()?.value());
        } else {
            return Err(m.error("expected `timestamp_ms`, `timestamp_s`, `mariadb_type = \"..\"` or `postgres_type = \"..\"`"));
        }
        Ok(())
    })?;
    Ok((time, mariadb, postgres))
}

fn expand(attr: proc_macro2::TokenStream, item: proc_macro2::TokenStream) -> syn::Result<proc_macro2::TokenStream> {
    // The arguments: table_id, version, encoding, name, crate.
    let args = Punctuated::<Meta, Token![,]>::parse_terminated.parse2(attr)?;
    let (mut id, mut version, mut encoding, mut name, mut krate_path) = (None, None, None::<String>, None::<String>, None::<syn::Path>);
    for arg in args {
        let Meta::NameValue(nv) = &arg else { return Err(syn::Error::new_spanned(arg, "expected `table_id = ..`, `version = ..`, `encoding = \"..\"`, `name = \"..\"` or `crate = \"..\"`")) };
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
    let mut primary: Option<(Ident, Type)> = None;
    let mut serial = false;
    let mut secondaries: Vec<IndexAttr> = Vec::new();
    let mut blobs: Vec<Ident> = Vec::new();
    let mut described: Vec<Described> = Vec::new();
    let mut walked: Vec<(Ident, Type)> = Vec::new();
    let mut top_refs: Vec<TopRef> = Vec::new();
    for field in fields.named.iter_mut() {
        let fident = field.ident.clone().expect("named");
        let serde = serde_field(&field.attrs);
        let (mut is_primary, mut index, mut is_blob) = (false, None::<String>, false);
        let (mut time, mut mariadb_type, mut postgres_type) = (None, None, None);
        let mut export_skip = false;
        let mut reference: Option<(String, syn::Attribute)> = None;
        let mut keep = Vec::new();
        for a in field.attrs.drain(..) {
            if a.path().is_ident("sql") {
                (time, mariadb_type, postgres_type) = sql_hints(&a)?;
                continue;
            }
            if a.path().is_ident("export") {
                a.parse_nested_meta(|m| if m.path.is_ident("skip") { Ok(()) } else { Err(m.error("expected #[export(skip)]")) })?;
                export_skip = true;
                continue;
            }
            if a.path().is_ident("reference") {
                let mut on_delete = None;
                a.parse_nested_meta(|m| {
                    if m.path.is_ident("on_delete") {
                        let v = m.value()?.parse::<syn::LitStr>()?;
                        match v.value().as_str() {
                            "restrict" | "set_null" => on_delete = Some(v.value()),
                            _ => return Err(syn::Error::new_spanned(v, "on_delete is \"restrict\" or \"set_null\" (as SQL's ON DELETE RESTRICT and SET NULL)")),
                        }
                        Ok(())
                    } else {
                        Err(m.error("expected `on_delete = \"restrict\"` or `on_delete = \"set_null\"`"))
                    }
                })?;
                let on_delete = on_delete.ok_or_else(|| syn::Error::new_spanned(&a, "expected #[reference(on_delete = \"restrict\")] or #[reference(on_delete = \"set_null\")]"))?;
                reference = Some((on_delete, a));
                continue;
            }
            if a.path().is_ident("primary_key") {
                is_primary = true;
                if primary.is_some() {
                    return Err(syn::Error::new_spanned(&a, "a model has one #[primary_key]"));
                }
                if let Meta::List(_) = &a.meta {
                    a.parse_nested_meta(|m| if m.path.is_ident("serial") { Ok(()) } else { Err(m.error("expected #[primary_key(serial)]")) })?;
                    if !is_named(&field.ty, "u64") {
                        return Err(syn::Error::new_spanned(&field.ty, "a serial key is a u64"));
                    }
                    serial = true;
                }
                primary = Some((fident.clone(), field.ty.clone()));
            } else if a.path().is_ident("blob") {
                blobs.push(fident.clone());
                is_blob = true;
            } else if a.path().is_ident("index") {
                index = Some(fident.to_string());
                let (mut unique, mut optional) = (false, false);
                if let Meta::List(_) = &a.meta {
                    a.parse_nested_meta(|m| {
                        if m.path.is_ident("unique") {
                            unique = true;
                        } else if m.path.is_ident("optional") {
                            optional = true;
                        } else {
                            return Err(m.error("expected `unique` or `optional`"));
                        }
                        Ok(())
                    })?;
                }
                let ty = if optional {
                    option_inner(&field.ty).ok_or_else(|| syn::Error::new_spanned(&field.ty, "an optional index is on an Option<T>"))?
                } else {
                    field.ty.clone()
                };
                secondaries.push(IndexAttr { field: fident.clone(), ty, unique, optional });
            } else {
                keep.push(a);
            }
        }
        field.attrs = keep;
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
        } else if let Some(t) = &time {
            if generic_of(ty, "Option").is_some() {
                quote!(#db::Shape::Option(::std::boxed::Box::new(#db::Shape::Time(#t))))
            } else {
                quote!(#db::Shape::Time(#t))
            }
        } else {
            probe(ty)
        };
        described.push(Described { name, shape, primary: is_primary, serial: is_primary && serial, index, flatten: serde.flatten, mariadb_type, postgres_type, export_skip });
    }
    let (pk, pk_ty) = primary.ok_or_else(|| syn::Error::new_spanned(&ident, "a model needs a #[primary_key] field"))?;

    let encoding = match encoding.as_deref() {
        Some("postcard") => quote!(#db::Encoding::Postcard),
        _ => quote!(#db::Encoding::Json),
    };
    let pushes = secondaries.iter().map(|s| {
        let (f, n) = (&s.field, s.field.to_string());
        if s.optional {
            quote! {
                if let ::core::option::Option::Some(k) = &self.#f {
                    keys.push(#db::IndexKey { index: #n.to_string(), key: #db::ToKey::to_key(k) });
                }
            }
        } else {
            quote! { keys.push(#db::IndexKey { index: #n.to_string(), key: #db::ToKey::to_key(&self.#f) }); }
        }
    });
    let index_list = secondaries.iter().map(|s| {
        let (n, u) = (s.field.to_string(), s.unique);
        quote!((#n, #u))
    });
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
        let (name, shape, primary, serial, flatten, export_skip) = (&d.name, &d.shape, d.primary, d.serial, d.flatten, d.export_skip);
        let opt = |o: &Option<String>| match o {
            Some(s) => quote!(::core::option::Option::Some(::std::string::String::from(#s))),
            None => quote!(::core::option::Option::None),
        };
        let (index, mariadb, postgres) = (opt(&d.index), opt(&d.mariadb_type), opt(&d.postgres_type));
        quote! {{
            let mut f = #db::FieldDef::new(#name, #shape);
            f.primary = #primary;
            f.serial = #serial;
            f.index = #index;
            f.flatten = #flatten;
            f.mariadb_type = #mariadb;
            f.postgres_type = #postgres;
            f.export_skip = #export_skip;
            f
        }}
    });
    let key_ident = format_ident!("{}Index", ident);
    let mut key_consts: Vec<proc_macro2::TokenStream> = secondaries
        .iter()
        .map(|s| {
            let (f, ty, n) = (&s.field, &s.ty, s.field.to_string());
            quote!(pub const #f: #db::Index<#ident, #ty> = #db::Index::new(#n);)
        })
        .collect();
    // A top-level reference is indexed whether or not it says #[index].
    for r in top_refs.iter().filter(|r| !secondaries.iter().any(|s| s.field == r.field)) {
        let (f, ty, n) = (&r.field, &r.ty, path(&r.field));
        key_consts.push(quote!(pub const #f: #db::Index<#ident, #ty> = #db::Index::new(#n);));
    }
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

    let serial_fn = if serial {
        quote! {
            fn serial_id(&self) -> ::core::option::Option<u64> {
                ::core::option::Option::Some(self.#pk)
            }
        }
    } else {
        quote!()
    };

    Ok(quote! {
        #input

        impl #db::Model for #ident {
            const TABLE_ID: u32 = #id;
            const NAME: &'static str = #name;
            const VERSION: u32 = #version;
            const ENCODING: #db::Encoding = #encoding;
            type Key = #pk_ty;
            const SERIAL: bool = #serial;

            fn primary_key(&self) -> #pk_ty {
                ::core::clone::Clone::clone(&self.#pk)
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

            // `&&Probe` picks `Describe` or the JSON fallback (autoref specialisation).
            #[allow(clippy::needless_borrow)]
            fn fields() -> #db::FieldsDef {
                #[allow(unused_imports)]
                use #db::core::fields::probe::{Described as _, Undescribed as _};
                #db::FieldsDef { fields: ::std::vec![#(#field_defs),*] }
            }

            #blob_fns
            #reference_fns
        }

        #key_type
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
