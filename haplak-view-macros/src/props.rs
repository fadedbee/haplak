//! The builder of a component's struct, which its tag is compiled to: see haplak-view's
//! `pure::props`. Each required field is a `bool` in the builder's type, so that a tag without one
//! is an error that names it.

use crate::krate;
use proc_macro2::TokenStream as Tokens;
use quote::{format_ident, quote};
use syn::{Data, DeriveInput, Expr, Field, Fields, GenericArgument, Ident, PathArguments, Type};

enum Kind {
    Required,
    /// May be left out, for this.
    Default(Tokens),
    /// An `Option`, `None` if left out: its inner type.
    Optional(Type),
    /// A `Vec<Slot<'a, T>>`: the slot's type, and its lifetime and `T`.
    Slots(Tokens, Type),
    /// An `Attrs`.
    Rest,
}

/// The last segment of a type's path, with its arguments.
fn last(ty: &Type) -> Option<(&Ident, Vec<&GenericArgument>)> {
    let Type::Path(p) = ty else { return None };
    let seg = p.path.segments.last()?;
    let args = match &seg.arguments {
        PathArguments::AngleBracketed(a) => a.args.iter().collect(),
        _ => Vec::new(),
    };
    Some((&seg.ident, args))
}

fn kind(f: &Field) -> syn::Result<Kind> {
    let mut default = None;
    for a in f.attrs.iter().filter(|a| a.path().is_ident("prop")) {
        a.parse_nested_meta(|m| {
            if !m.path.is_ident("default") {
                return Err(m.error("expected #[prop(default)] or #[prop(default = value)]"));
            }
            default = Some(match m.value() {
                Ok(v) => {
                    let e: Expr = v.parse()?;
                    quote! { #e }
                }
                Err(_) => quote! { ::core::default::Default::default() },
            });
            Ok(())
        })?;
    }
    if let Some(d) = default {
        return Ok(Kind::Default(d));
    }
    let Some((name, args)) = last(&f.ty) else { return Ok(Kind::Required) };
    match (name.to_string().as_str(), args.as_slice()) {
        ("Option", [GenericArgument::Type(t)]) => Ok(Kind::Optional(t.clone())),
        ("Attrs", []) => Ok(Kind::Rest),
        ("Vec", [GenericArgument::Type(t)]) => match last(t) {
            Some((slot, args)) if slot == "Slot" => {
                let life = args.iter().find_map(|a| if let GenericArgument::Lifetime(l) = a { Some(quote! { + #l }) } else { None });
                let given = args.iter().find_map(|a| if let GenericArgument::Type(t) = a { Some(t.clone()) } else { None });
                Ok(Kind::Slots(life.unwrap_or_default(), given.unwrap_or_else(|| syn::parse_quote! { () })))
            }
            _ => Ok(Kind::Required),
        },
        _ => Ok(Kind::Required),
    }
}

/// `ProductCard` → `product_card`.
fn snake(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        if c.is_uppercase() && !out.is_empty() {
            out.push('_');
        }
        out.extend(c.to_lowercase());
    }
    out
}

pub fn derive(input: &DeriveInput) -> syn::Result<Tokens> {
    let rv = krate();
    let Data::Struct(data) = &input.data else { return Ok(quote! {}) };
    let none = syn::punctuated::Punctuated::new();
    let fields = match &data.fields {
        Fields::Named(f) => &f.named,
        Fields::Unit => &none,
        // Its fields have no names for a tag to give.
        Fields::Unnamed(_) => return Ok(quote! {}),
    };
    let (vis, name, tag) = (&input.vis, &input.ident, snake(&input.ident.to_string()));
    let (ig, tg, wc) = input.generics.split_for_impl();
    let mut kinds = Vec::new();
    for f in fields {
        kinds.push((f.ident.as_ref().expect("a named field"), &f.ty, kind(f)?));
    }
    let required: Vec<&Ident> = kinds.iter().filter(|(_, _, k)| matches!(k, Kind::Required)).map(|(f, _, _)| *f).collect();
    let flags: Vec<Ident> = (0..required.len()).map(|i| format_ident!("__G{i}")).collect();
    let mut generics = input.generics.clone();
    for g in &flags {
        generics.params.push(syn::parse_quote! { const #g: bool });
    }
    let (pig, ptg, _) = generics.split_for_impl();
    // The builder's type with these flags in place of its own.
    let with = |flags: &[Tokens]| {
        let own = input.generics.params.iter().map(|p| match p {
            syn::GenericParam::Lifetime(l) => { let l = &l.lifetime; quote! { #l } }
            syn::GenericParam::Type(t) => { let t = &t.ident; quote! { #t } }
            syn::GenericParam::Const(c) => { let c = &c.ident; quote! { #c } }
        });
        quote! { __Props<#(#own,)* #(#flags),*> }
    };
    let nothing_yet = with(&flags.iter().map(|_| quote! { false }).collect::<Vec<_>>());

    let (mut held, mut empty, mut setters, mut built, mut needs, mut bounds, mut rest) = (vec![], vec![], vec![], vec![], vec![], vec![], quote! {});
    for (f, ty, k) in &kinds {
        match k {
            Kind::Required => {
                let i = required.iter().position(|r| r == f).expect("a required field");
                let (need, flag) = (format_ident!("__Needs{i}"), &flags[i]);
                let message = if *f == "inner" { format!("<.{tag}> needs an inner block: <.{tag}>...</.{tag}>") } else { format!("<.{tag}> needs {f}={{...}}") };
                let note = format!("`{name}`'s `{f}` may be left out if it's an Option, or has #[prop(default)]");
                needs.push(quote! {
                    #[diagnostic::on_unimplemented(message = #message, label = #message, note = #note)]
                    #vis trait #need {}
                    impl #need for #rv::Given<true> {}
                });
                bounds.push(quote! { #rv::Given<#flag>: #need });
                let given = with(&flags.iter().enumerate().map(|(j, g)| if i == j { quote! { true } } else { quote! { #g } }).collect::<Vec<_>>());
                held.push(quote! { #f: ::core::option::Option<#ty> });
                empty.push(quote! { #f: ::core::option::Option::None });
                setters.push(quote! {
                    #vis fn #f(self, value: #ty) -> #given {
                        let mut fields = self.0;
                        fields.#f = ::core::option::Option::Some(value);
                        __Props(fields)
                    }
                });
                built.push(quote! { #f: self.0.#f.expect("given, as its type says") });
            }
            Kind::Default(d) => {
                held.push(quote! { #f: ::core::option::Option<#ty> });
                empty.push(quote! { #f: ::core::option::Option::None });
                setters.push(quote! {
                    #vis fn #f(mut self, value: #ty) -> Self {
                        self.0.#f = ::core::option::Option::Some(value);
                        self
                    }
                });
                built.push(quote! { #f: match self.0.#f { ::core::option::Option::Some(given) => given, ::core::option::Option::None => #d } });
            }
            Kind::Optional(inner) => {
                held.push(quote! { #f: #ty });
                empty.push(quote! { #f: ::core::option::Option::None });
                setters.push(quote! {
                    #vis fn #f(mut self, value: impl ::core::convert::Into<::core::option::Option<#inner>>) -> Self {
                        self.0.#f = value.into();
                        self
                    }
                });
                built.push(quote! { #f: self.0.#f });
            }
            Kind::Slots(life, given) => {
                held.push(quote! { #f: #ty });
                empty.push(quote! { #f: ::std::vec::Vec::new() });
                setters.push(quote! {
                    #vis fn #f(mut self, shown: bool, attrs: ::std::vec::Vec<(&'static str, ::std::string::String)>, block: impl Fn(&#given) -> #rv::Rendered #life) -> Self {
                        if shown {
                            self.0.#f.push(#rv::Slot::new(attrs, block));
                        }
                        self
                    }
                });
                built.push(quote! { #f: self.0.#f });
            }
            Kind::Rest => {
                held.push(quote! { #f: #ty });
                empty.push(quote! { #f: #rv::Attrs::new() });
                built.push(quote! { #f: self.0.#f });
                rest = quote! {
                    impl #pig #rv::TakesAttrs for __Props #ptg #wc {
                        fn __rest(&mut self) -> &mut #rv::Attrs {
                            &mut self.0.#f
                        }
                    }
                };
            }
        }
    }
    let whole = if matches!(data.fields, Fields::Unit) { quote! { #name } } else { quote! { #name { #(#built),* } } };
    Ok(quote! {
        #[allow(warnings, clippy::all, clippy::pedantic, clippy::nursery)]
        const _: () = {
            #vis struct __Fields #ig #wc { #(#held),* }
            #vis struct __Props #pig (__Fields #tg) #wc;
            #(#needs)*
            impl #ig #name #tg #wc {
                #[doc(hidden)]
                #vis fn __props() -> #nothing_yet {
                    __Props(__Fields { #(#empty),* })
                }
            }
            impl #pig __Props #ptg #wc {
                #(#setters)*
                #vis fn __build(self) -> #name #tg where #(#bounds),* {
                    #whole
                }
            }
            #rest
        };
    })
}
