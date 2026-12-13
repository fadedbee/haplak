//! `#[derive(FormData)]`: a struct read from a live form, as an Ecto
//! changeset casts and validates one.  Generates
//! `pub fn from_form(form: &mut haplak_view::Form, lang: &haplak_view::Lang) -> Option<Self>`,
//! which reads every field, sets each failing field's error on the form
//! (a `haplak_view::Message`), and returns `None` if any failed.
//!
//! - `#[form(parse = f)]`: `f(&str) -> Result<T, E>` gets the value as
//!   typed, read in the viewer's locale (its digits and separators made
//!   ASCII: see `Lang::parsable`), and makes the field's value
//!   (`E: Into<Message>`).
//! - `#[form(check = f)]` (a `String` field): `f(&str) -> Result<(), E>`
//!   checks the trimmed value (`E: Into<Message>`).
//! - `#[form(raw)]` (a `String` field): the value as typed, untrimmed (for
//!   passwords).  With `check`, the check sees it untrimmed too.
//! - `#[form(name = "field")]`: the form field's name, when it is not the
//!   struct field's.
//! - No `parse`: the field is a `String`, trimmed unless `raw`.

use proc_macro2::TokenStream as Tokens;
use quote::quote;
use syn::ext::IdentExt;
use syn::spanned::Spanned;
use syn::{Data, DeriveInput, Error, Fields, LitStr, Path};

#[derive(Default)]
struct FieldArgs {
    parse: Option<Path>,
    check: Option<Path>,
    raw: bool,
    name: Option<String>,
}

fn field_args(field: &syn::Field) -> syn::Result<FieldArgs> {
    let mut a = FieldArgs::default();
    for attr in field.attrs.iter().filter(|a| a.path().is_ident("form")) {
        attr.parse_nested_meta(|m| {
            if m.path.is_ident("parse") {
                a.parse = Some(m.value()?.parse()?);
            } else if m.path.is_ident("check") {
                a.check = Some(m.value()?.parse()?);
            } else if m.path.is_ident("raw") {
                a.raw = true;
            } else if m.path.is_ident("name") {
                a.name = Some(m.value()?.parse::<LitStr>()?.value());
            } else {
                return Err(m.error("expected `parse = f`, `check = f`, `raw` or `name = \"field\"`"));
            }
            Ok(())
        })?;
    }
    if a.parse.is_some() && (a.check.is_some() || a.raw) {
        return Err(Error::new(field.span(), "`parse` gets the value as typed: put any checks in the parse function"));
    }
    Ok(a)
}

pub fn derive(input: &DeriveInput) -> syn::Result<Tokens> {
    let rv = crate::krate();
    let Data::Struct(data) = &input.data else {
        return Err(Error::new(input.ident.span(), "#[derive(FormData)] needs a struct with named fields"));
    };
    let Fields::Named(fields) = &data.fields else {
        return Err(Error::new(input.ident.span(), "#[derive(FormData)] needs a struct with named fields"));
    };
    let mut reads = Vec::new();
    let mut names = Vec::new();
    for f in &fields.named {
        let ident = f.ident.as_ref().expect("named");
        let a = field_args(f)?;
        let name = a.name.unwrap_or_else(|| ident.unraw().to_string());
        let fail = quote! {
            ::std::result::Result::Err(e) => {
                form.set_error(#name, ::std::convert::Into::<#rv::Message>::into(e));
                ::std::option::Option::None
            }
        };
        let read = match (&a.parse, &a.check) {
            (Some(parse), _) => quote! {
                match (#parse)(&lang.parsable(form.value(#name))) {
                    ::std::result::Result::Ok(v) => ::std::option::Option::Some(v),
                    #fail
                }
            },
            (None, check) => {
                let value = if a.raw { quote! { form.value(#name) } } else { quote! { form.trimmed(#name) } };
                match check {
                    Some(check) => quote! {{
                        let v: ::std::string::String = ::std::string::ToString::to_string(#value);
                        match (#check)(&v) {
                            ::std::result::Result::Ok(()) => ::std::option::Option::Some(v),
                            #fail
                        }
                    }},
                    None => quote! { ::std::option::Option::Some(::std::string::ToString::to_string(#value)) },
                }
            }
        };
        reads.push(quote! { let #ident = #read; });
        names.push(ident);
    }
    let ty = &input.ident;
    let (ig, tg, wc) = input.generics.split_for_impl();
    Ok(quote! {
        impl #ig #ty #tg #wc {
            /// Reads the form: `None`, with each failing field's error set
            /// on the form, if any field is wrong.
            pub fn from_form(form: &mut #rv::Form, lang: &#rv::Lang) -> ::std::option::Option<Self> {
                let _ = lang;
                #(#reads)*
                ::std::option::Option::Some(#ty { #(#names: #names?),* })
            }
        }
    })
}
