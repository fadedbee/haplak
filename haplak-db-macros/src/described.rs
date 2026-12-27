//! What `#[haplak_db::model]` tells `query!` about a model. A proc macro can't see another
//! item's fields, so the model macro also generates a hidden `macro_rules!` macro that hands a
//! description of the model (its fields, primary key, indexes and sums) to whatever macro it is
//! given. It is re-exported under the model's own name (macros and types have separate
//! namespaces), so wherever `Product` is in scope, so is `Product!`:
//!
//! ```ignore
//! Product! { { path::to::callback } rest of the call }
//! // expands to
//! path::to::callback! { @model { name(Product) table_id(1) version(1) .. } rest of the call }
//! ```
//!
//! A query of several models (a `JOIN`) calls each model's macro in turn, each adding its
//! `@model { .. }` before the rest. The types in a description are as the model's module wrote
//! them, so they may not name anything where the query is: they're for reading, not for paths.

use super::{option_inner, plain, IndexAttr, Over, SumAttr, SumValue, TopRef};
use haplak_db_query::{FieldInfo, FieldKind, IndexInfo, IndexOn, ModelInfo, SumInfo, ViewInfo};
use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::parse::{ParseStream, Parser};
use syn::{braced, bracketed, parenthesized, Ident, LitInt, LitStr, Token, Type, Visibility};

/// What the model macro knows of the model, for its description.
pub(crate) struct Model<'a> {
    pub ident: &'a Ident,
    pub vis: &'a Visibility,
    // For `SUM` and joins, which come later.
    #[allow(dead_code)]
    pub table_id: u32,
    #[allow(dead_code)]
    pub version: u32,
    pub pks: &'a [Ident],
    pub pk_ty: &'a TokenStream,
    pub fields: &'a [(Ident, Type)],
    pub indexes: &'a [IndexAttr],
    pub top_refs: &'a [TopRef],
    pub sums: &'a [SumAttr],
    /// The model's item as written, to tell apart two models of the same name, table id and
    /// version (an example of a change made without a new version, say).
    pub item: String,
}

/// The name of the constant on the model for index `name`: `Order::__haplak_index_customer`.
pub(crate) fn query_const(name: &str) -> Ident {
    format_ident!("__haplak_index_{}", name.strip_prefix("r#").unwrap_or(name))
}

/// The name of the constant on the model for sum `name`: `Order::__haplak_sum_total_pence`.
pub(crate) fn query_sum_const(name: &str) -> Ident {
    format_ident!("__haplak_sum_{}", name.strip_prefix("r#").unwrap_or(name))
}

/// The hidden macro, and its re-export under the model's name.
pub(crate) fn hidden_macro(m: &Model) -> TokenStream {
    let name = format!("__haplak_model_{}_{}_{}", m.table_id, m.version, plain(m.ident));
    exported(&name, m.ident, m.vis, &m.item, &describe(m))
}

/// The hidden macro of a view: its model's description, then what the view adds to it.
/// `model`: the tokens inside the model's `@model { .. }`, which a view is given by calling the
/// model's own macro where the view is declared (so a query of the view needs only the view in
/// scope).
pub(crate) fn hidden_view_macro(model: &TokenStream, view: &View) -> TokenStream {
    let View { ident, vis, row, own, item } = view;
    let own = own.iter().map(|(f, ty)| {
        let optional = option_inner(ty).is_some().then(|| quote!(optional));
        quote!({ #f (#ty) #optional })
    });
    let description = quote!(#model view(#ident #row) own[#(#own)*]);
    exported(&format!("__haplak_view_{}", plain(ident)), ident, vis, item, &description)
}

/// What the `db_view` macro knows of a view, for its description.
pub(crate) struct View {
    pub ident: Ident,
    pub vis: Visibility,
    /// The field holding its model's row.
    pub row: Ident,
    /// Its other fields.
    pub own: Vec<(Ident, Type)>,
    /// Its item as written, as [`Model::item`].
    pub item: String,
}

/// A `macro_rules!` called `name` (and a hash of `item`) that hands `description` on, and its
/// re-export as `ident`.
fn exported(name: &str, ident: &Ident, vis: &Visibility, item: &str, description: &TokenStream) -> TokenStream {
    // An exported macro is at the crate's root, so its name must differ from every other
    // model's: an old version's, say, of the same name in another module. A hash of the item
    // (FNV-1a, the same on every build) tells apart even two of the same version.
    let hash = item.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3));
    let name = format_ident!("{name}_{:08x}", hash as u32);
    let rules = quote! {
        ({ $($callback:tt)* } $($rest:tt)*) => {
            $($callback)* ! { @model { #description } $($rest)* }
        };
    };
    // Exported (at the crate's root) only for a `pub` model, so that other crates can query it;
    // otherwise as visible as the model.
    let export = matches!(vis, Visibility::Public(_)).then(|| quote!(#[macro_export]));
    quote! {
        #[doc(hidden)]
        #export
        #[allow(unused_macros)]
        macro_rules! #name { #rules }
        #[doc(hidden)]
        #[allow(unused_imports)]
        #vis use #name as #ident;
    }
}

/// The description's tokens.
fn describe(m: &Model) -> TokenStream {
    let (ident, pks, pk_ty) = (m.ident, m.pks, m.pk_ty);
    let (table_id, version) = (proc_macro2::Literal::u32_unsuffixed(m.table_id), proc_macro2::Literal::u32_unsuffixed(m.version));
    let fields = m.fields.iter().map(|(f, ty)| {
        let optional = option_inner(ty).is_some().then(|| quote!(optional));
        let reference = m.top_refs.iter().find(|r| r.field == *f).map(|r| {
            let r = &r.ty;
            quote!(reference(#r))
        });
        // An unchecked `Id<M>`, which a join with `ON` follows too.
        let inner = option_inner(ty).unwrap_or_else(|| ty.clone());
        let id = super::is_named(&inner, "Id").then(|| quote!(id(#inner)));
        quote!({ #f (#ty) #optional #reference #id })
    });
    let mut indexes: Vec<TokenStream> = m
        .indexes
        .iter()
        .map(|i| {
            let (name, ty) = (&i.name, &i.ty);
            let on = match &i.over {
                Over::Field(f) => quote!(field(#f)),
                Over::Fields(fs) => {
                    let fs = fs.iter().map(|(f, _)| f);
                    quote!(fields(#(#fs),*))
                }
                Over::By(..) => quote!(function),
            };
            let unique = i.unique.then(|| quote!(unique));
            let optional = i.optional.then(|| quote!(optional));
            quote!({ #name (#ty) #on #unique #optional })
        })
        .collect();
    // A top-level reference has an index of its own, named after it, whether or not it is
    // also a `#[index]`.
    for r in m.top_refs {
        let name = plain(&r.field);
        if m.indexes.iter().any(|i| i.name == name) {
            continue;
        }
        let (f, ty) = (&r.field, &r.ty);
        let optional = m.fields.iter().any(|(g, t)| g == f && option_inner(t).is_some()).then(|| quote!(optional));
        indexes.push(quote!({ #name (#ty) field(#f) #optional }));
    }
    let sums = m.sums.iter().map(|s| {
        let name = &s.name;
        let total = format_ident!("{}", s.total);
        let of = match &s.value {
            SumValue::Field(f, _) => quote!(of(#f)),
            SumValue::By(_) => quote!(value),
        };
        let by = s.by.as_ref().map(|b| quote!(by(#b)));
        quote!({ #name (#total) #of #by })
    });
    quote! {
        name(#ident) table_id(#table_id) version(#version) primary_key([#(#pks)*] (#pk_ty))
        fields[#(#fields)*] indexes[#(#indexes)*] sums[#(#sums)*]
    }
}

/// A description read back, as `query!` reads it: the planner's view, and the types and
/// idents the expansion needs.
pub(crate) struct Described {
    pub info: ModelInfo,
    pub ident: Ident,
    // For `SUM` and joins, which come later.
    #[allow(dead_code)]
    pub table_id: u32,
    #[allow(dead_code)]
    pub version: u32,
    /// Each field's ident (perhaps `r#type`) and type, in order.
    pub fields: Vec<(Ident, Type)>,
    /// Each index's key type, and whether it is a tuple of its fields' (`fields(..)`), by name.
    pub index_keys: Vec<DescribedIndex>,
    #[allow(dead_code)]
    pub sums: Vec<DescribedSum>,
    /// For a view, the field holding its model's row (`info.view` has its own fields' names).
    pub row: Option<Ident>,
}

pub(crate) struct DescribedIndex {
    pub name: String,
    #[allow(dead_code)]
    pub ty: Type,
    pub tuple: bool,
}

#[allow(dead_code)]
pub(crate) struct DescribedSum {
    pub name: String,
    pub total: Ident,
    /// The field it adds up (none: a function of the row).
    pub of: Option<Ident>,
    pub by: Option<Ident>,
}

/// Reads the tokens inside `@model { .. }`.
pub(crate) fn parse_described(tokens: TokenStream) -> syn::Result<Described> {
    Parser::parse2(described, tokens)
}

fn tagged<T>(input: ParseStream, tag: &str, inner: impl FnOnce(ParseStream) -> syn::Result<T>) -> syn::Result<T> {
    let t: Ident = input.parse()?;
    if t != tag {
        return Err(syn::Error::new(t.span(), format!("expected `{tag}` in a model's description")));
    }
    let content;
    parenthesized!(content in input);
    inner(&content)
}

fn typed(input: ParseStream) -> syn::Result<Type> {
    let content;
    parenthesized!(content in input);
    content.parse()
}

fn described(input: ParseStream) -> syn::Result<Described> {
    let ident: Ident = tagged(input, "name", |c| c.parse())?;
    let table_id = tagged(input, "table_id", |c| c.parse::<LitInt>()?.base10_parse())?;
    let version = tagged(input, "version", |c| c.parse::<LitInt>()?.base10_parse())?;
    let (pks, _pk_ty) = tagged(input, "primary_key", |c| {
        let names;
        bracketed!(names in c);
        let mut pks = Vec::new();
        while !names.is_empty() {
            pks.push(Ident::parse_any_ident(&names)?);
        }
        Ok((pks, typed(c)?))
    })?;

    let list = |input: ParseStream, tag: &str| -> syn::Result<Vec<TokenStream>> {
        let t: Ident = input.parse()?;
        if t != tag {
            return Err(syn::Error::new(t.span(), format!("expected `{tag}[..]` in a model's description")));
        }
        let content;
        bracketed!(content in input);
        let mut entries = Vec::new();
        while !content.is_empty() {
            let entry;
            braced!(entry in content);
            entries.push(entry.parse()?);
        }
        Ok(entries)
    };

    let mut fields = Vec::new();
    let mut infos = Vec::new();
    for e in list(input, "fields")? {
        let (f, ty, info) = field(e)?;
        fields.push((f, ty));
        infos.push(info);
    }

    let mut indexes = Vec::new();
    let mut index_keys = Vec::new();
    for e in list(input, "indexes")? {
        Parser::parse2(
            |c: ParseStream| {
                let name = c.parse::<LitStr>()?.value();
                let ty = typed(c)?;
                let (mut on, mut unique, mut optional, mut tuple) = (IndexOn::Function, false, false, false);
                while !c.is_empty() {
                    let flag: Ident = c.parse()?;
                    match flag.to_string().as_str() {
                        "fields" | "field" => {
                            let content;
                            parenthesized!(content in c);
                            let fs = content.parse_terminated(Ident::parse_any_ident, Token![,])?;
                            on = IndexOn::Fields(fs.iter().map(plain).collect());
                            tuple = flag == "fields";
                        }
                        "function" => on = IndexOn::Function,
                        "unique" => unique = true,
                        "optional" => optional = true,
                        other => return Err(syn::Error::new(flag.span(), format!("`{other}` isn't an index's flag"))),
                    }
                }
                indexes.push(IndexInfo { name: name.clone(), on, unique, optional });
                index_keys.push(DescribedIndex { name, ty, tuple });
                Ok(())
            },
            e,
        )?;
    }

    let mut sums = Vec::new();
    for e in list(input, "sums")? {
        Parser::parse2(
            |c: ParseStream| {
                let name = c.parse::<LitStr>()?.value();
                let total = {
                    let content;
                    parenthesized!(content in c);
                    content.parse::<Ident>()?
                };
                let (mut of, mut by) = (None, None);
                while !c.is_empty() {
                    let flag: Ident = c.parse()?;
                    match flag.to_string().as_str() {
                        "of" => of = Some(tagged_inner(c)?),
                        "value" => {}
                        "by" => by = Some(tagged_inner(c)?),
                        other => return Err(syn::Error::new(flag.span(), format!("`{other}` isn't a sum's flag"))),
                    }
                }
                sums.push(DescribedSum { name, total, of, by });
                Ok(())
            },
            e,
        )?;
    }

    // A view of it: the view's name in place of the model's, and its own fields after it.
    let (mut ident, mut row, mut view) = (ident, None, None);
    if !input.is_empty() {
        let (name, its_row) = tagged(input, "view", |c| Ok((Ident::parse_any_ident(c)?, Ident::parse_any_ident(c)?)))?;
        let mut own = Vec::new();
        for e in list(input, "own")? {
            let (f, ty, info) = field(e)?;
            own.push(info.name.clone());
            fields.push((f, ty));
            infos.push(info);
        }
        view = Some(ViewInfo { of: plain(&ident), own });
        (ident, row) = (name, Some(its_row));
    }

    let sum_infos = sums.iter().map(|s: &DescribedSum| SumInfo { name: s.name.clone(), field: s.of.as_ref().map(plain), by: s.by.as_ref().map(plain) }).collect();
    let info = ModelInfo { name: plain(&ident), primary_key: pks.iter().map(plain).collect(), fields: infos, indexes, sums: sum_infos, view };
    Ok(Described { info, ident, table_id, version, fields, index_keys, sums, row })
}

/// One field's entry in a description: `{ name (Type) flags.. }`.
fn field(e: TokenStream) -> syn::Result<(Ident, Type, FieldInfo)> {
    Parser::parse2(
        |c: ParseStream| {
            let f: Ident = c.parse()?;
            let ty = typed(c)?;
            let (mut optional, mut kind) = (false, FieldKind::Plain);
            while !c.is_empty() {
                let flag: Ident = c.parse()?;
                match flag.to_string().as_str() {
                    "optional" => optional = true,
                    "reference" => {
                        let r = typed(c)?;
                        // `Ref<M>`: the model it names.
                        let target = super::generic_of(&r, "Ref").map_or_else(String::new, |t| quote!(#t).to_string().replace(' ', ""));
                        kind = FieldKind::Reference { target: target.rsplit("::").next().unwrap_or_default().to_string() };
                    }
                    "id" => {
                        let r = typed(c)?;
                        let target = super::generic_of(&r, "Id").map_or_else(String::new, |t| quote!(#t).to_string().replace(' ', ""));
                        kind = FieldKind::Id { target: target.rsplit("::").next().unwrap_or_default().to_string() };
                    }
                    other => return Err(syn::Error::new(flag.span(), format!("`{other}` isn't a field's flag"))),
                }
            }
            let info = FieldInfo { name: plain(&f), optional, kind };
            Ok((f, ty, info))
        },
        e,
    )
}

fn tagged_inner(c: ParseStream) -> syn::Result<Ident> {
    let content;
    parenthesized!(content in c);
    Ident::parse_any_ident(&content)
}

/// So that `Ident::parse_any_ident` reads as a function.
trait AnyIdent {
    fn parse_any_ident(input: ParseStream) -> syn::Result<Ident>;
}

impl AnyIdent for Ident {
    fn parse_any_ident(input: ParseStream) -> syn::Result<Ident> {
        use syn::ext::IdentExt;
        Ident::parse_any(input)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proc_macro2::TokenTree;

    /// The tokens inside `@model { .. }`, wherever they are in `out`.
    fn description(out: TokenStream) -> Option<TokenStream> {
        let tokens: Vec<TokenTree> = out.into_iter().collect();
        for (i, t) in tokens.iter().enumerate() {
            if let (TokenTree::Punct(p), Some(TokenTree::Ident(m)), Some(TokenTree::Group(g))) = (t, tokens.get(i + 1), tokens.get(i + 2))
                && p.as_char() == '@'
                && m == "model"
            {
                return Some(g.stream());
            }
            if let TokenTree::Group(g) = t
                && let Some(d) = description(g.stream())
            {
                return Some(d);
            }
        }
        None
    }

    fn described(args: TokenStream, item: TokenStream) -> (String, Described) {
        let out = crate::expand(quote!(table_id = 4, version = 2, crate = "haplak_db", #args), item).unwrap();
        let text = out.to_string();
        (text, parse_described(description(out).expect("a description")).unwrap())
    }

    #[test]
    fn a_models_description_reads_back_as_the_planner_sees_it() {
        let (out, d) = described(
            quote!(index(fields(customer, day)), sum(of = total_pence, by = customer, name = "spent"), sum(value = Order::with_tip, name = "taken")),
            quote!(pub struct Order {
                #[primary_key]
                pub id: u64,
                #[index]
                pub day: u32,
                pub customer: Ref<crate::Customer>,
                pub gift_for: Option<Ref<Customer>>,
                pub referrer: Option<haplak_db::Id<Customer>>,
                #[index(unique, optional)]
                pub r#ref: Option<String>,
                pub lines: Vec<Line>,
                #[sum]
                #[sum(by = day)]
                pub total_pence: i64,
            }),
        );
        assert!(out.contains("# [macro_export]") && out.contains("pub use __haplak_model_4_2_Order_") && out.contains(" as Order ;"), "{out}");
        assert_eq!((d.ident.to_string(), d.table_id, d.version), ("Order".into(), 4, 2));
        let info = &d.info;
        assert_eq!(info.primary_key, ["id"]);
        let field = |n: &str| info.fields.iter().find(|f| f.name == n).unwrap_or_else(|| panic!("{n}"));
        assert_eq!(info.fields.len(), 8);
        assert_eq!(field("customer").kind, FieldKind::Reference { target: "Customer".into() });
        assert!(field("gift_for").optional && field("gift_for").kind == FieldKind::Reference { target: "Customer".into() });
        assert!(field("referrer").optional && field("referrer").kind == FieldKind::Id { target: "Customer".into() }, "an unchecked Id");
        assert!(field("ref").optional && field("ref").kind == FieldKind::Plain, "a raw ident is named without its r#");
        assert_eq!(d.fields[5].0.to_string(), "r#ref", "but kept to read the field with");
        // Lists and structs may hold references, but only the running program knows.
        assert_eq!(field("lines").kind, FieldKind::Plain);

        let index = |n: &str| info.indexes.iter().find(|i| i.name == n).unwrap_or_else(|| panic!("{n} in {:?}", info.indexes));
        assert_eq!(index("day").on, IndexOn::Fields(vec!["day".into()]));
        assert!(index("r#ref").unique && index("r#ref").optional, "named as the database names it");
        assert_eq!(index("customer_day").on, IndexOn::Fields(vec!["customer".into(), "day".into()]));
        assert_eq!(index("customer").on, IndexOn::Fields(vec!["customer".into()]), "a reference's own index");
        assert!(index("gift_for").optional && !index("customer").optional);
        let key = |n: &str| d.index_keys.iter().find(|i| i.name == n).map(|i| { let t = &i.ty; (quote!(#t).to_string(), i.tuple) }).unwrap();
        assert_eq!(key("customer_day"), ("(Ref < crate :: Customer > , u32)".into(), true));
        assert_eq!(key("gift_for"), ("Ref < Customer >".into(), false));

        let sums: Vec<_> = d.sums.iter().map(|s| (s.name.as_str(), s.total.to_string(), s.of.as_ref().map(Ident::to_string), s.by.as_ref().map(Ident::to_string))).collect();
        assert!(sums.contains(&("spent", "i128".into(), Some("total_pence".into()), Some("customer".into()))), "{sums:?}");
        assert!(sums.contains(&("taken", "i128".into(), None, None)), "{sums:?}");
        assert!(sums.contains(&("total_pence_by_day", "i128".into(), Some("total_pence".into()), Some("day".into()))), "{sums:?}");
    }

    #[test]
    fn a_model_that_isnt_pub_keeps_its_macro_in_its_module() {
        for (vis, use_) in [(quote!(), "] use __haplak_model_4_2_T_"), (quote!(pub(crate)), "pub (crate) use __haplak_model_4_2_T_")] {
            let (out, d) = described(quote!(), quote!(#vis struct T { #[primary_key] id: (u32, String) }));
            assert!(!out.contains("macro_export") && out.contains(use_), "{out}");
            assert!(d.info.indexes.is_empty() && d.sums.is_empty());
            assert_eq!(d.info.primary_key, ["id"]);
        }
    }
}
