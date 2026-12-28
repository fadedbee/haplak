//! `#[haplak_db::db_view(of = Model)]`: a struct of a model's row (`#[row]`), totals other
//! models keep for it (`#[sum(OtherSum::name)]`), and values worked out from those
//! (`#[value(product.stock - held)]`), read and watched as the model is.
//!
//! `query!` reads a view as it reads a model, so a view has a hidden macro under its name too
//! (see `described.rs`): its model's description, and its own fields. The model's own macro
//! gives that description to `__view_expand`, called where the view is declared.

use super::{described, found_path, lit_str, plain};
use proc_macro2::{Ident, TokenStream, TokenTree};
use quote::{quote, quote_spanned};
use std::collections::BTreeSet;
use syn::parse::{ParseStream, Parser};
use syn::punctuated::Punctuated;
use syn::spanned::Spanned;
use syn::{braced, Data, DeriveInput, Fields, LitStr, Meta, Token, Type};

/// What a view's own field is.
enum Own {
    /// A total another model keeps: the sum.
    Sum(syn::Path),
    /// Worked out from the row and the fields before it.
    Value(Box<syn::Expr>),
}

/// One of a view's own fields.
struct Field {
    name: Ident,
    ty: Type,
    own: Own,
    /// `#[secret]` and `#[export(skip)]`: as on a model's fields, for the data console.
    secret: bool,
    hidden: bool,
}

const FIELD: &str = "a view's field is its row (#[row]), a total another model keeps for it (#[sum(OtherModelSum::name)]), or a value worked out from the fields before it (#[value(product.stock - held)])";

pub(crate) fn expand(attr: TokenStream, item: TokenStream) -> syn::Result<TokenStream> {
    let args = Punctuated::<Meta, Token![,]>::parse_terminated.parse2(attr.clone())?;
    let (mut db, mut of) = (found_path(), None::<syn::Path>);
    for arg in args {
        match &arg {
            Meta::NameValue(nv) if nv.path.is_ident("crate") => {
                let Some(path) = lit_str(&nv.value) else { return Err(syn::Error::new_spanned(&nv.value, "expected a string")) };
                let path: syn::Path = syn::parse_str(&path)?;
                db = quote!(#path);
            }
            Meta::NameValue(nv) if nv.path.is_ident("of") => match &nv.value {
                syn::Expr::Path(p) => of = Some(p.path.clone()),
                other => return Err(syn::Error::new_spanned(other, "expected the model a view is of: `of = Product`")),
            },
            _ => return Err(syn::Error::new_spanned(arg, "expected `of = Model` (and perhaps `crate = \"..\"`)")),
        }
    }
    let mut input: DeriveInput = syn::parse2(item)?;
    let of = of.ok_or_else(|| syn::Error::new_spanned(&input.ident, "say which model this is a view of: #[haplak_db::db_view(of = Product)]"))?;
    if !input.generics.params.is_empty() {
        return Err(syn::Error::new_spanned(&input.generics, "a view can't be generic"));
    }
    let item = quote!(#input).to_string();
    let (ident, vis) = (input.ident.clone(), input.vis.clone());
    let Data::Struct(data) = &mut input.data else { return Err(syn::Error::new_spanned(&ident, "#[haplak_db::db_view] is for a struct")) };
    let Fields::Named(fields) = &mut data.fields else { return Err(syn::Error::new_spanned(&ident, "a view has named fields")) };
    let (mut row, mut own) = (None::<Ident>, Vec::<Field>::new());
    for field in fields.named.iter_mut() {
        let name = field.ident.clone().expect("named");
        let mut kept = Vec::new();
        let (mut is_row, mut what, mut secret, mut hidden) = (false, None, false, false);
        for a in field.attrs.drain(..) {
            if a.path().is_ident("row") {
                a.meta.require_path_only()?;
                is_row = true;
            } else if a.path().is_ident("sum") {
                let path: syn::Path = a.parse_args().map_err(|e| syn::Error::new(e.span(), "expected #[sum(OtherModelSum::sum_by_reference)]: a sum grouped by a reference to the view's model"))?;
                what = Some(Own::Sum(path));
            } else if a.path().is_ident("value") {
                let value: syn::Expr = a.parse_args().map_err(|e| syn::Error::new(e.span(), "expected an expression over the fields before this one: #[value(product.stock - held)]"))?;
                what = Some(Own::Value(Box::new(value)));
            } else if a.path().is_ident("secret") {
                a.meta.require_path_only()?;
                secret = true;
            } else if a.path().is_ident("export") {
                let skip: Ident = a.parse_args()?;
                if skip != "skip" {
                    return Err(syn::Error::new_spanned(skip, "expected #[export(skip)]"));
                }
                hidden = true;
            } else {
                kept.push(a);
            }
        }
        field.attrs = kept;
        match (is_row, what) {
            (true, None) if row.is_some() => return Err(syn::Error::new_spanned(&name, "a view has one #[row]")),
            (true, None) => row = Some(name),
            (false, Some(what)) => own.push(Field { name, ty: field.ty.clone(), own: what, secret, hidden }),
            _ => return Err(syn::Error::new_spanned(&name, FIELD)),
        }
    }
    let row = row.ok_or_else(|| syn::Error::new_spanned(&ident, "a view needs its model's row: a field marked #[row]"))?;

    // Its own fields, in order: each may use the row and those before it.
    let mut at = 0usize;
    let made = own.iter().map(|f| {
        let (name, ty) = (&f.name, &f.ty);
        match &f.own {
            Own::Sum(path) => {
                let (what, n) = (format!("{ident}'s {name}"), syn::Index::from(at));
                at += 1;
                quote!(let #name: #ty = #db::view_total(#path, totals[#n], #what)?;)
            }
            Own::Value(value) => quote_spanned!(value.span()=> let #name: #ty = #value;),
        }
    });
    let made: Vec<TokenStream> = made.collect();
    let names: Vec<&Ident> = own.iter().map(|f| &f.name).collect();
    let sums: Vec<&syn::Path> = own.iter().filter_map(|f| if let Own::Sum(p) = &f.own { Some(p) } else { None }).collect();
    let defs = own.iter().map(|f| {
        let (name, shape, secret, hidden) = (plain(&f.name), &f.ty, f.secret, f.hidden);
        // What a value is worked out from: if one of those isn't to be shown, nor is it.
        let from = match &f.own {
            Own::Sum(_) => quote!(#db::ViewFrom::Sum),
            Own::Value(value) => {
                let mut named = BTreeSet::new();
                idents(quote!(#value), &mut named);
                quote!(#db::ViewFrom::Value(&[#(#named),*]))
            }
        };
        quote! {{
            let mut f = #db::FieldDef::new(#name, (&&#db::pure::fields::probe::Probe::<#shape>::new()).shape());
            f.secret = #secret;
            f.export_skip = #hidden;
            (f, #from)
        }}
    });
    let json = names.iter().zip(&own).map(|(n, f)| quote_spanned!(f.ty.span()=> #db::view_json(&self.#n)?));
    let (name, row_name) = (plain(&ident), plain(&row));
    let own_fields = own.iter().map(|f| {
        let (name, ty) = (&f.name, &f.ty);
        quote!({ #name (#ty) })
    });
    Ok(quote! {
        #input

        impl #db::View for #ident {
            const NAME: &'static str = #name;
            const ROW: &'static str = #row_name;
            type Of = #of;
            fn row(&self) -> &#of {
                &self.#row
            }
            fn summed() -> ::std::vec::Vec<#db::ViewSum> {
                ::std::vec![#(#db::view_sum::<#of, _, _>(#sums)),*]
            }
            #[allow(unused_variables)]
            fn from_totals(__row: #of, totals: &[#db::Amount]) -> ::core::result::Result<Self, #db::Error> {
                let #row = &__row;
                #(#made)*
                ::core::result::Result::Ok(#ident { #row: __row, #(#names),* })
            }
            #[allow(clippy::needless_borrow)]
            fn own_fields() -> ::std::vec::Vec<(#db::FieldDef, #db::ViewFrom)> {
                #[allow(unused_imports)]
                use #db::pure::fields::probe::{Described as _, Undescribed as _};
                ::std::vec![#(#defs),*]
            }
            fn own_json(&self) -> ::core::result::Result<::std::vec::Vec<#db::ViewJson>, #db::Error> {
                ::core::result::Result::Ok(::std::vec![#(#json),*])
            }
        }

        // A view is its row and more: the row's fields and methods are the view's
        // (`stocked.name`, `stocked.price()`).
        impl ::core::ops::Deref for #ident {
            type Target = #of;
            fn deref(&self) -> &#of {
                &self.#row
            }
        }

        // Reading is these impls' job, not the view's own: the model may still be in an app's
        // `pure`, where `Tx` and `Database` are banned.
        #[allow(clippy::disallowed_types)]
        impl #db::Readable for #ident {
            type Key = <#of as #db::Model>::Key;
            fn get_in(tx: &mut #db::Tx<'_>, key: &#db::Key) -> ::core::result::Result<::core::option::Option<Self>, #db::Error> {
                #db::view_get::<Self>(tx, key)
            }
            fn first_n_in(tx: &mut #db::Tx<'_>, range: &#db::KeyRange, limit: usize) -> ::core::result::Result<::std::vec::Vec<Self>, #db::Error> {
                #db::view_first_n::<Self>(tx, range, limit)
            }
        }

        #[allow(clippy::disallowed_types)]
        impl #db::Watchable for #ident {
            type Watch = #db::ViewWatch<Self>;
            fn watch_in(db: &#db::Database, range: #db::KeyRange) -> ::core::result::Result<Self::Watch, #db::Error> {
                #db::view_watch::<Self>(db, range)
            }
        }

        // For `query!`: the model's description, with this added to it.
        #of ! { { #db::__view_expand } @view { { #vis } #ident #row { #(#own_fields)* } #item } }
    })
}

/// Every name in `tokens`.
fn idents(tokens: TokenStream, out: &mut BTreeSet<String>) {
    for t in tokens {
        match t {
            TokenTree::Ident(i) => {
                out.insert(plain(&i));
            }
            TokenTree::Group(g) => idents(g.stream(), out),
            _ => {}
        }
    }
}

/// `__view_expand`: `@model { description } @view { {vis} Name row { fields } "item" }`: the
/// view's hidden macro. It is only here that the model's fields and the view's are both known.
pub(crate) fn expand_macro(input: TokenStream) -> syn::Result<TokenStream> {
    let (model, view) = Parser::parse2(
        |c: ParseStream| {
            let part = |c: ParseStream| -> syn::Result<TokenStream> {
                c.parse::<Token![@]>()?;
                c.parse::<Ident>()?;
                let inner;
                braced!(inner in c);
                inner.parse()
            };
            Ok((part(c)?, part(c)?))
        },
        input,
    )?;
    let view = Parser::parse2(
        |c: ParseStream| {
            let (vis, fields);
            braced!(vis in c);
            let vis = vis.parse()?;
            let (ident, row) = (c.parse()?, c.parse()?);
            braced!(fields in c);
            let mut own = Vec::new();
            while !fields.is_empty() {
                let (one, ty);
                braced!(one in fields);
                let name: Ident = one.parse()?;
                syn::parenthesized!(ty in one);
                own.push((name, ty.parse()?));
            }
            Ok(described::View { ident, vis, row, own, item: c.parse::<LitStr>()?.value() })
        },
        view,
    )?;
    let of = described::parse_described(model.clone())?;
    for (name, _) in &view.own {
        if of.info.fields.iter().any(|f| f.name == plain(name)) {
            return Err(syn::Error::new_spanned(name, format!("{} has a field `{name}` too, so a query couldn't tell which it meant: give this one another name", of.info.name)));
        }
    }
    Ok(described::hidden_view_macro(&model, &view))
}
