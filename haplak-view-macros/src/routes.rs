//! `routes!`: an app's named routes, each a pattern and a function building
//! its path.
//!
//! ```ignore
//! haplak_view::routes! {
//!     /// The list of accounts.
//!     accounts = "/accounts",
//!     account = "/accounts/{number}",
//! }
//! ```
//!
//! generates, for each route, a constant holding the pattern (`ACCOUNT`, for
//! the router) and a function building the path (`account(number)`, for
//! links, navigation and redirects), whose arguments are the pattern's
//! parameters, in order, each `impl Display` and percent-encoded.  A
//! malformed pattern, a repeated name or parameter, or a parameter that
//! isn't a Rust identifier is a build error, and so is a link to a route
//! that doesn't exist or with the wrong arguments.

use proc_macro2::TokenStream as Tokens;
use quote::{format_ident, quote};
use syn::parse::{Parse, ParseStream};
use syn::{Attribute, Error, Ident, LitStr, Token};

struct Route {
    attrs: Vec<Attribute>,
    name: Ident,
    pattern: LitStr,
}

pub struct Routes(Vec<Route>);

impl Parse for Routes {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let mut routes = Vec::new();
        while !input.is_empty() {
            let attrs = input.call(Attribute::parse_outer)?;
            let name: Ident = input.parse()?;
            input.parse::<Token![=]>()?;
            let pattern: LitStr = input.parse()?;
            routes.push(Route { attrs, name, pattern });
            if !input.is_empty() {
                input.parse::<Token![,]>()?;
            }
        }
        Ok(Routes(routes))
    }
}

enum Segment {
    Fixed(String),
    Param(Ident),
}

/// A pattern's segments, as haplak-view's router reads them (`/a/{b}/c`).
fn segments(pattern: &LitStr) -> syn::Result<Vec<Segment>> {
    let p = pattern.value();
    let err = |why: String| Error::new(pattern.span(), why);
    if !p.starts_with('/') {
        return Err(err(format!("a route must start with '/': {p:?}")));
    }
    if p.contains(['?', '#']) {
        return Err(err(format!("a route is a path, without a query or fragment: {p:?}")));
    }
    let mut out = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for s in p.split('/').filter(|s| !s.is_empty()) {
        match s.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
            Some(name) => {
                let ident = syn::parse_str::<Ident>(name).map_err(|_| err(format!("parameter {{{name}}} in {p:?} must be a Rust identifier")))?;
                if seen.iter().any(|n| n == name) {
                    return Err(err(format!("parameter {{{name}}} appears twice in {p:?}")));
                }
                seen.push(name.to_string());
                out.push(Segment::Param(ident));
            }
            None if s.contains(['{', '}']) => return Err(err(format!("a parameter must be a whole segment, as {{name}}: {p:?}"))),
            None => out.push(Segment::Fixed(s.to_string())),
        }
    }
    Ok(out)
}

pub fn expand(routes: Routes) -> syn::Result<Tokens> {
    let rv = crate::krate();
    let mut items = Vec::new();
    let mut names: Vec<String> = Vec::new();
    for r in &routes.0 {
        let name = r.name.to_string();
        if names.contains(&name) {
            return Err(Error::new(r.name.span(), format!("route {name} is named twice")));
        }
        names.push(name.clone());
        let segs = segments(&r.pattern)?;
        let constant = format_ident!("{}", name.to_uppercase(), span = r.name.span());
        let pattern = &r.pattern;
        let attrs = &r.attrs;
        let params: Vec<&Ident> = segs.iter().filter_map(|s| if let Segment::Param(i) = s { Some(i) } else { None }).collect();
        let pushes = segs.iter().map(|s| match s {
            Segment::Fixed(f) => {
                let text = format!("/{f}");
                quote!(path.push_str(#text);)
            }
            Segment::Param(i) => quote! {
                path.push('/');
                path.push_str(&#rv::encode_segment(&#i.to_string()));
            },
        });
        let fname = &r.name;
        let doc_const = format!(" The pattern of the `{name}` route, `{}`, for the router.", pattern.value());
        let doc_fn = format!(" The path of the `{name}` route, `{}`, each parameter percent-encoded.", pattern.value());
        let empty = segs.is_empty().then(|| quote!(path.push('/');));
        items.push(quote! {
            #(#attrs)*
            #[doc = #doc_const]
            #[allow(dead_code)]
            pub const #constant: &str = #pattern;
            #(#attrs)*
            #[doc = #doc_fn]
            #[allow(dead_code)]
            pub fn #fname(#(#params: impl ::std::fmt::Display),*) -> ::std::string::String {
                let mut path = ::std::string::String::new();
                #(#pushes)*
                #empty
                path
            }
        });
    }
    Ok(quote!(#(#items)*))
}
