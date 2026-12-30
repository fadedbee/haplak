//! `#[derive(Template)]` for haplak-view.
//!
//! ```ignore
//! #[derive(haplak_view::Template)]
//! #[template("accounts.heex")] // in the crate's templates/ directory
//! struct AccountsPage<'a> { title: &'a str, rows: Vec<Row> }
//! ```
//!
//! compiles the HEEx-like file at build time into an `impl Template`, whose
//! `render` builds a `haplak_view::Rendered`: fixed HTML as `&'static` statics,
//! and a slot for each `{expr}`, dynamic attribute, `:if` and `:for`.
//! Template errors are reported at build time, with the file's line and
//! column.  See the parse module for the syntax.
//!
//! Translation (see the catalog module): `{t("key", n = @count)}` in a
//! template, and `msg!("key", n = count)` in code, check at build time that
//! the crate's `locales/` defines the key in every locale and that every
//! argument its text uses is given.  In a crate with `locales/`, a
//! template's own text (and its `placeholder`, `title`, `alt`,
//! `aria-label` and `<.input label>`) must come from the catalogue, except
//! in `templates/tests/` and `templates/examples/`.

mod asset;
mod catalog;
mod form_data;
mod parse;
mod props;
mod routes;

use parse::{ANIMATE, Attr, Element, HIGHLIGHT, Node, Pos, WORDS, assigns, parse, split_for};
use proc_macro::TokenStream;
use proc_macro2::{Span, TokenStream as Tokens};
use quote::{format_ident, quote};
use syn::visit_mut::VisitMut;
use syn::{DeriveInput, Expr, LitStr, Pat, parse_macro_input};

/// The path to haplak-view's items in the calling crate's code: `::haplak_view` (or its renamed
/// dependency) when the crate depends on haplak-view or is haplak-view (whose `extern crate self
/// as haplak_view;` makes the path work inside it), else `::haplak::view` when it depends only
/// on haplak, which re-exports haplak-view. If neither is found, `::haplak_view`, so the error
/// names the crate to add.
fn krate() -> Tokens {
    use proc_macro_crate::{FoundCrate, crate_name};
    let ident = |name: &str| syn::Ident::new(name, Span::call_site());
    match crate_name("haplak-view") {
        Ok(FoundCrate::Itself) => return quote!(::haplak_view),
        Ok(FoundCrate::Name(name)) => {
            let name = ident(&name);
            return quote!(::#name);
        }
        Err(_) => {}
    }
    match crate_name("haplak") {
        Ok(FoundCrate::Name(name)) => {
            let name = ident(&name);
            quote!(::#name::view)
        }
        _ => quote!(::haplak_view),
    }
}

/// `routes! { name = "/pattern/{param}", ... }`: an app's named routes.
/// Each gives a constant with the pattern (`NAME`, for the router) and a
/// function building the path (`name(param)`, for links, navigation and
/// redirects), whose arguments are percent-encoded.  Bad patterns are build
/// errors.  See the routes module.
#[proc_macro]
pub fn routes(input: TokenStream) -> TokenStream {
    let parsed = parse_macro_input!(input as routes::Routes);
    routes::expand(parsed).unwrap_or_else(|e| e.to_compile_error()).into()
}

/// `catalogue!()`: the crate's `locales/{locale}/*.ftl`, embedded, as a
/// `haplak_view::Catalogue`.  Fails the build if a file doesn't parse, or the
/// locales don't define the same messages (a regional variant, `en-US`, may
/// leave out those a complete locale of its language, `en-GB`, defines).
#[proc_macro]
pub fn catalogue(input: TokenStream) -> TokenStream {
    let rv = crate::krate();
    if !input.is_empty() {
        return syn::Error::new(Span::call_site(), "catalogue!() takes no arguments: it reads the crate's locales/").to_compile_error().into();
    }
    let cat = match catalog::for_crate() {
        Ok(Some(c)) => c,
        Ok(None) => return syn::Error::new(Span::call_site(), "catalogue!() needs a locales/ directory beside Cargo.toml").to_compile_error().into(),
        Err(e) => return syn::Error::new(Span::call_site(), e).to_compile_error().into(),
    };
    let entries = cat.files.iter().map(|(tag, rel, abs)| {
        let abs = abs.to_string_lossy().to_string();
        quote! { (#tag, #rel, include_str!(#abs)) }
    });
    quote! { #rv::Catalogue(&[#(#entries),*]) }.into()
}

/// `assets!()`: the crate's `assets/` directory, embedded, as a
/// `haplak_view::Assets` served under `/assets/`.
#[proc_macro]
pub fn assets(input: TokenStream) -> TokenStream {
    let rv = crate::krate();
    if !input.is_empty() {
        return syn::Error::new(Span::call_site(), "assets!() takes no arguments: it embeds the crate's assets/").to_compile_error().into();
    }
    let files = match asset::dir().and_then(|d| if d.is_dir() { asset::files(&d) } else { Err("assets!() needs an assets/ directory beside Cargo.toml".into()) }) {
        Ok(f) => f,
        Err(e) => return syn::Error::new(Span::call_site(), e).to_compile_error().into(),
    };
    let entries = files.iter().map(|(name, path)| {
        let path = path.to_string_lossy().to_string();
        quote! { (#name, include_bytes!(#path) as &'static [u8]) }
    });
    let prefix = asset::PREFIX;
    quote! { #rv::Assets::new(#prefix, &[#(#entries),*]) }.into()
}

/// `asset!("app.css")`: where the crate's `assets/app.css` is served,
/// `"/assets/app-<hash>.css"`, worked out while compiling.  Fails the build if
/// there's no such file.
#[proc_macro]
pub fn asset(input: TokenStream) -> TokenStream {
    let lit = parse_macro_input!(input as LitStr);
    let found = asset::find(&lit.value()).and_then(|p| std::fs::read(&p).map(|body| (p, body)).map_err(|e| format!("reading assets/{}: {e}", lit.value())));
    let (path, body) = match found {
        Ok(f) => f,
        Err(e) => return syn::Error::new(lit.span(), e).to_compile_error().into(),
    };
    let href = asset::href(&lit.value(), &body);
    let path = path.to_string_lossy().to_string();
    // Rebuilds when the file changes.
    quote! { { const _: &[u8] = include_bytes!(#path); #href } }.into()
}

/// `msg!("key", name = value, ...)`: a `haplak_view::Message`, whose key and
/// arguments are checked against the crate's `locales/` at build time.
#[proc_macro]
pub fn msg(input: TokenStream) -> TokenStream {
    let parsed = syn::parse::Parser::parse(
        |s: syn::parse::ParseStream| {
            let key: LitStr = s.parse()?;
            let mut args = Vec::new();
            while !s.is_empty() {
                s.parse::<syn::Token![,]>()?;
                if s.is_empty() {
                    break;
                }
                let name: syn::Ident = s.parse()?;
                s.parse::<syn::Token![=]>()?;
                let value: Expr = s.parse()?;
                args.push((name, value));
            }
            Ok((key, args))
        },
        input,
    );
    let (key, args) = match parsed {
        Ok(p) => p,
        Err(e) => return e.to_compile_error().into(),
    };
    let names: Vec<String> = args.iter().map(|(n, _)| n.to_string()).collect();
    match catalog::for_crate() {
        Ok(Some(c)) => {
            if let Err(e) = c.check(&key.value(), &names) {
                return syn::Error::new(key.span(), e).to_compile_error().into();
            }
        }
        Ok(None) => return syn::Error::new(key.span(), "msg! needs a locales/ directory beside Cargo.toml").to_compile_error().into(),
        Err(e) => return syn::Error::new(key.span(), e).to_compile_error().into(),
    }
    message_tokens(&key, &args).into()
}

fn message_tokens(key: &LitStr, args: &[(syn::Ident, Expr)]) -> Tokens {
    let rv = crate::krate();
    let pushes = args.iter().map(|(n, v)| {
        let n = n.to_string();
        quote! { .arg(#n, #v) }
    });
    quote! { #rv::Message::new(#key) #(#pushes)* }
}

/// Rewrites `t("key", n = x)` calls in a template expression into
/// `lang.t(&Message::new("key").arg("n", x))`, checking each key.
struct Translate<'a> {
    catalog: Option<&'a catalog::Catalog>,
    errors: Vec<String>,
}

impl VisitMut for Translate<'_> {
    fn visit_expr_mut(&mut self, e: &mut Expr) {
        syn::visit_mut::visit_expr_mut(self, e);
        let Expr::Call(call) = e else { return };
        let Expr::Path(p) = &*call.func else { return };
        if !p.path.is_ident("t") {
            return;
        }
        let mut it = call.args.iter();
        let Some(Expr::Lit(syn::ExprLit { lit: syn::Lit::Str(key), .. })) = it.next() else {
            self.errors.push("t(...) needs a string literal key first: t(\"key\", name = value)".into());
            return;
        };
        let mut args = Vec::new();
        for a in it {
            match a {
                Expr::Assign(a) => match &*a.left {
                    Expr::Path(n) if n.path.get_ident().is_some() => args.push((n.path.get_ident().unwrap().clone(), field_cloned(&a.right))),
                    _ => self.errors.push("t(...)'s arguments are `name = value`".into()),
                },
                _ => self.errors.push("t(...)'s arguments are `name = value`".into()),
            }
        }
        let names: Vec<String> = args.iter().map(|(n, _)| n.to_string()).collect();
        match self.catalog {
            Some(c) => {
                if let Err(err) = c.check(&key.value(), &names) {
                    self.errors.push(err);
                }
            }
            None => self.errors.push("t(...) needs a locales/ directory beside Cargo.toml".into()),
        }
        let m = message_tokens(key, &args);
        *e = syn::parse_quote! { lang.t(&#m) };
    }
}

/// A message argument that is one of the template's fields (`@node`, now `self.node`), cloned:
/// rendering borrows the template, so a field that isn't `Copy` (a `String`) can't be moved
/// into the message. Anything else is left as written.
fn field_cloned(value: &Expr) -> Expr {
    match value {
        Expr::Field(f) if matches!(&*f.base, Expr::Path(p) if p.path.is_ident("self")) => syn::parse_quote! { ::core::clone::Clone::clone(&#f) },
        other => other.clone(),
    }
}

/// `#[derive(FormData)]`: `from_form(&mut Form) -> Option<Self>`; see the
/// form_data module.
#[proc_macro_derive(FormData, attributes(form))]
pub fn derive_form_data(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    match form_data::derive(&input) {
        Ok(ts) => ts.into(),
        Err(e) => e.to_compile_error().into(),
    }
}

/// `#[derive(Template)]` with `#[template("card.heex")]`: see the crate's documentation. A
/// template's struct is also a component, `<.card title="Hello">...</.card>`, whose fields are
/// its attributes. A tag may leave out a field that is an `Option` (`None`), a `Vec<Slot<..>>`
/// (none of those slots), or has `#[prop(default)]` or `#[prop(default = 3)]`; and a field that is
/// an `Attrs` takes the attributes that no field is named after (`class`, `phx-click`).
#[proc_macro_derive(Template, attributes(template, prop))]
pub fn derive_template(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    let props = match props::derive(&input) {
        Ok(ts) => ts,
        Err(e) => e.to_compile_error(),
    };
    let template: Tokens = match derive(&input) {
        Ok(ts) => ts,
        Err(e) => with_stand_in(e, &input, "Template", |rv| quote! {
            fn render(&self, _: &#rv::RenderContext) -> #rv::Rendered {
                ::core::unreachable!("the template didn't compile")
            }
        })
        .into(),
    };
    quote! { #props #template }.into()
}

/// `#[derive(Component)]`: lets a struct with an `impl Template` of its own be a component's tag,
/// as those with `#[derive(Template)]` (which includes this) are.
#[proc_macro_derive(Component, attributes(prop))]
pub fn derive_component(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    props::derive(&input).unwrap_or_else(|e| e.to_compile_error()).into()
}

/// `#[derive(TextTemplate)]` with `#[text_template("mail/reset.txt")]`: a
/// plain-text template (an email's text), compiled at build time into an
/// `impl TextTemplate`, whose `render_text` builds a `String`.  `{expr}`
/// (with `@field` for `self.field`) and `{t("key", ...)}` work as in HEEx-like
/// templates, but nothing is escaped, and there are no tags: every `{`
/// starts an expression, which ends at its matching `}`.  In a translated
/// crate, words must come from the catalogue, as in any template.
#[proc_macro_derive(TextTemplate, attributes(text_template))]
pub fn derive_text_template(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    match derive_text(&input) {
        Ok(ts) => ts.into(),
        Err(e) => with_stand_in(e, &input, "TextTemplate", |rv| quote! {
            fn render_text(&self, _: &#rv::Lang) -> ::std::string::String {
                ::core::unreachable!("the template didn't compile")
            }
        }),
    }
}

/// A template's error, and a stand-in impl of the trait, so that each use of the struct
/// doesn't add a second error ("the trait bound `Home: Template` is not satisfied") to the
/// one that says what's wrong. The crate can't build, so the stand-in never runs. `method`
/// writes the trait's method, given the crate's path.
fn with_stand_in(e: syn::Error, input: &DeriveInput, trait_name: &str, method: impl FnOnce(&Tokens) -> Tokens) -> TokenStream {
    let rv = krate();
    let trait_name = syn::Ident::new(trait_name, Span::call_site());
    let method = method(&rv);
    let name = &input.ident;
    let (ig, tg, wc) = input.generics.split_for_impl();
    let error = e.to_compile_error();
    quote! {
        #error
        impl #ig #rv::#trait_name for #name #tg #wc { #method }
    }
    .into()
}

/// A text template's parts: text, and `{expr}`s with where they start.
fn text_parts(src: &str) -> Result<Vec<Node>, String> {
    let mut out = Vec::new();
    let (mut line, mut col) = (1, 1);
    let mut text = String::new();
    let mut chars = src.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '{' {
            if c == '}' {
                return Err(format!("{line}:{col}: a '}}' with no '{{' before it"));
            }
            text.push(c);
            if c == '\n' { line += 1; col = 1 } else { col += 1 }
            continue;
        }
        let pos = Pos { line, col };
        col += 1;
        let (mut depth, mut expr, mut quoted) = (1, String::new(), false);
        loop {
            let Some(c) = chars.next() else { return Err(format!("{pos}: '{{' is never closed")) };
            if c == '\n' { line += 1; col = 1 } else { col += 1 }
            match c {
                '"' => quoted = !quoted,
                '\\' if quoted => {
                    expr.push(c);
                    if let Some(n) = chars.next() {
                        expr.push(n);
                    }
                    continue;
                }
                '{' if !quoted => depth += 1,
                '}' if !quoted => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                _ => {}
            }
            expr.push(c);
        }
        if !text.is_empty() {
            out.push(Node::Text(std::mem::take(&mut text)));
        }
        out.push(Node::Expr(expr.trim().to_string(), pos));
    }
    if !text.is_empty() {
        out.push(Node::Text(text));
    }
    Ok(out)
}

fn derive_text(input: &DeriveInput) -> syn::Result<Tokens> {
    let rv = crate::krate();
    let (lit, span) = attr_path(input, "text_template", "#[derive(TextTemplate)] needs #[text_template(\"file.txt\")], a file in the crate's templates/ directory")?;
    let dir = std::env::var("CARGO_MANIFEST_DIR").map_err(|_| syn::Error::new(span, "CARGO_MANIFEST_DIR is not set"))?;
    let path = std::path::Path::new(&dir).join("templates").join(lit.value());
    let shown = format!("templates/{}", lit.value());
    let src = std::fs::read_to_string(&path).map_err(|e| syn::Error::new(lit.span(), format!("reading {shown}: {e}")))?;
    // A text file ends with one newline, which the text keeps.
    let src = format!("{}\n", src.trim_end());
    let parts = text_parts(&src).map_err(|e| syn::Error::new(lit.span(), format!("{shown}:{e}")))?;
    let catalog = catalog::for_crate().map_err(|e| syn::Error::new(lit.span(), e))?;
    let strict = catalog.is_some() && !lit.value().starts_with("tests/") && !lit.value().starts_with("examples/");
    let mut g = Gen { file: shown, span: lit.span(), next: 0, catalog, strict, lines: Vec::new(), owner: String::new(), named: 0, loops: 0 };
    let mut pushes = Vec::new();
    for p in &parts {
        match p {
            Node::Text(t) => {
                g.check_text(t, &Pos { line: 0, col: 0 })?;
                pushes.push(quote! { out.push_str(#t); });
            }
            Node::Expr(src, pos) => {
                let e = g.placed(src, pos)?;
                pushes.push(quote! { out.push_str(&#rv::text_of(&#e, lang)); });
            }
            Node::Element(_) => unreachable!("text templates have no elements"),
        }
    }
    let name = &input.ident;
    let (ig, tg, wc) = input.generics.split_for_impl();
    let path_str = path.to_string_lossy().to_string();
    let code = quote! {
        // Generated: the template's own code is the person's, but not how it's laid out here.
        #[allow(warnings, clippy::all, clippy::pedantic, clippy::nursery)]
        impl #ig #rv::TextTemplate for #name #tg #wc {
            fn render_text(&self, lang: &#rv::Lang) -> ::std::string::String {
                // Rebuilds when the template changes.
                const _: &[u8] = include_bytes!(#path_str);
                let _ = lang;
                let mut out = ::std::string::String::new();
                #(#pushes)*
                out
            }
        }
    };
    generated(&name.to_string(), &g.lines, code, &path)
}

fn template_path(input: &DeriveInput) -> syn::Result<(LitStr, Span)> {
    attr_path(input, "template", "#[derive(Template)] needs #[template(\"file.heex\")], a file in the crate's templates/ directory")
}

fn attr_path(input: &DeriveInput, name: &str, missing: &str) -> syn::Result<(LitStr, Span)> {
    for attr in &input.attrs {
        if !attr.path().is_ident(name) {
            continue;
        }
        if let Ok(lit) = attr.parse_args::<LitStr>() {
            return Ok((lit, attr.pound_token.span));
        }
        let mut found = None;
        attr.parse_nested_meta(|m| {
            if m.path.is_ident("path") {
                found = Some(m.value()?.parse::<LitStr>()?);
                Ok(())
            } else {
                Err(m.error(format!("expected #[{name}(\"file\")] or #[{name}(path = \"file\")]")))
            }
        })?;
        if let Some(lit) = found {
            return Ok((lit, attr.pound_token.span));
        }
    }
    Err(syn::Error::new_spanned(&input.ident, missing))
}

fn derive(input: &DeriveInput) -> syn::Result<Tokens> {
    let rv = crate::krate();
    let (lit, span) = template_path(input)?;
    let dir = std::env::var("CARGO_MANIFEST_DIR").map_err(|_| syn::Error::new(span, "CARGO_MANIFEST_DIR is not set"))?;
    let path = std::path::Path::new(&dir).join("templates").join(lit.value());
    let shown = format!("templates/{}", lit.value());
    let src = std::fs::read_to_string(&path).map_err(|e| syn::Error::new(lit.span(), format!("reading {shown}: {e}")))?;
    // As HEEx does, the whitespace ending the file is not output.
    let nodes = parse(src.trim_end()).map_err(|e| syn::Error::new(lit.span(), format!("{shown}:{e}")))?;
    let catalog = catalog::for_crate().map_err(|e| syn::Error::new(lit.span(), e))?;
    let strict = catalog.is_some() && !lit.value().starts_with("tests/") && !lit.value().starts_with("examples/");
    let mut g = Gen { file: shown, span: lit.span(), next: 0, catalog, strict, lines: Vec::new(), owner: dashed(&input.ident.to_string()), named: 0, loops: 0 };
    let body = g.block(&nodes)?;
    let name = &input.ident;
    let (ig, tg, wc) = input.generics.split_for_impl();
    let path_str = path.to_string_lossy().to_string();
    let code = quote! {
        // Generated: the template's own code is the person's, but not how it's laid out here.
        #[allow(warnings, clippy::all, clippy::pedantic, clippy::nursery)]
        impl #ig #rv::Template for #name #tg #wc {
            fn render(&self, cx: &#rv::RenderContext) -> #rv::Rendered {
                // Rebuilds when the template changes.
                const _: &[u8] = include_bytes!(#path_str);
                let lang = cx.lang();
                #body
            }
        }
    };
    generated(&name.to_string(), &g.lines, code, &path)
}

/// The placeholder [`Gen::place`] leaves for its `n`th line. (The `__` at the end keeps
/// `__haplak_line_1__` from matching the start of `__haplak_line_10__`.)
fn placeholder(n: usize) -> String {
    format!("__haplak_line_{n}__")
}

/// A template's impl, `code`, with each of its `lines` in place of its placeholder.
///
/// Built by cargo, rustc is given `--out-dir` (a directory of its own for each crate it
/// compiles), so the code is written to a file there, with each expression on a line of its
/// own ending in a comment that gives its place in the template, and the derive expands to
/// `include!` of the file. rustc then reports a mistake in an expression (a misspelt field,
/// a wrong type) at that line, which shows the template's file, line and the expression as
/// written. Without `--out-dir` (rust-analyzer's macro server, say), or if the file can't be
/// written, the code is given inline, as tokens, and errors point at the derive.
fn generated(name: &str, lines: &[Line], code: Tokens, template: &std::path::Path) -> syn::Result<Tokens> {
    let mut text = code.to_string();
    for (n, line) in lines.iter().enumerate() {
        text = text.replace(&placeholder(n), &format!("\n{} // {}\n", line.code, line.place));
    }
    if let Some(path) = out_dir().and_then(|dir| write_generated(&dir, name, &text, template)) {
        let path = path.to_string_lossy().to_string();
        return Ok(quote! { include!(#path); });
    }
    text.parse().map_err(|e| syn::Error::new(Span::call_site(), format!("the template's generated code doesn't parse: {e}")))
}

/// Where rustc writes this crate's output, from its own arguments (a proc macro runs
/// inside rustc), with `haplak-templates` beside it.
fn out_dir() -> Option<std::path::PathBuf> {
    let args: Vec<String> = std::env::args().collect();
    let deps = args.iter().position(|a| a == "--out-dir").and_then(|i| args.get(i + 1))?;
    Some(std::path::Path::new(deps).parent()?.join("haplak-templates"))
}

/// Writes `text` to `<dir>/<name>-<hash>.rs`, unless that file already holds it. Written to
/// a temporary name first, then renamed, so rustc never reads half a file.
///
/// The file is given the template's modification time. Cargo builds a crate again when a
/// file it read is newer than the build's start, and this one is written during the build;
/// but it changes only when the template (or haplak-view) does, which cargo already watches.
fn write_generated(dir: &std::path::Path, name: &str, text: &str, template: &std::path::Path) -> Option<std::path::PathBuf> {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut h);
    let path = dir.join(format!("{name}-{:016x}.rs", h.finish()));
    if std::fs::read_to_string(&path).is_ok_and(|old| old == text) {
        return Some(path);
    }
    std::fs::create_dir_all(dir).ok()?;
    let tmp = dir.join(format!(".{name}-{}.tmp", std::process::id()));
    std::fs::write(&tmp, text).ok()?;
    if let Ok(time) = std::fs::metadata(template).and_then(|m| m.modified()) {
        let _ = std::fs::File::options().write(true).open(&tmp).and_then(|f| f.set_modified(time));
    }
    std::fs::rename(&tmp, &path).ok()?;
    Some(path)
}

/// One template's statics and slots, being built.
#[derive(Default)]
struct Block {
    statics: Vec<String>,
    dyns: Vec<Tokens>,
    cur: String,
}

impl Block {
    fn text(&mut self, s: &str) {
        self.cur.push_str(s);
    }

    fn slot(&mut self, ts: Tokens) {
        self.statics.push(std::mem::take(&mut self.cur));
        self.dyns.push(ts);
    }

    fn finish(mut self) -> (Vec<String>, Vec<Tokens>) {
        self.statics.push(self.cur);
        (self.statics, self.dyns)
    }
}

struct Gen {
    file: String,
    span: Span,
    next: usize,
    catalog: Option<std::sync::Arc<catalog::Catalog>>,
    /// Text must come from the catalogue.
    strict: bool,
    /// Each expression (or `:let`) from the template, where it was, and its code: written
    /// a line each by [`generated`], so that rustc's errors in them show the template's place.
    lines: Vec<Line>,
    /// The template's struct, for the ids that `:animate` and `:highlight` write: `home-page` for `HomePage`.
    owner: String,
    /// How many elements have been given such an id.
    named: usize,
    /// How many blocks that may be drawn several times (lists, slots) this is within.
    loops: usize,
}

/// One of a template's expressions, as [`Gen::placed`] left a placeholder for it.
struct Line {
    code: String,
    place: String,
}

/// Whether text (outside tags) has words, rather than only spaces,
/// punctuation, symbols and character references.
fn has_words(text: &str) -> bool {
    let mut s = text.to_string();
    while let (Some(a), Some(b)) = (s.find("<!--"), s.find("-->")) {
        if b < a {
            break;
        }
        s.replace_range(a..b + 3, "");
    }
    // `<!doctype html>`.
    while let Some(a) = s.find("<!") {
        let Some(b) = s[a..].find('>') else { break };
        s.replace_range(a..a + b + 1, "");
    }
    let mut out = String::new();
    let mut entity = false;
    for c in s.chars() {
        match c {
            '&' => entity = true,
            ';' if entity => entity = false,
            _ if entity => {}
            c => out.push(c),
        }
    }
    out.chars().any(char::is_alphabetic)
}

/// What an element that `:animate` is on does as it goes (`js::dispatch`, but that it holds up
/// the client until `app.js` says that the element can go).
const REMOVE: &str = r#"[["dispatch",{"event":"haplak:remove","blocking":true}]]"#;

/// Attributes people read.
const READ_ATTRS: &[&str] = &["placeholder", "title", "alt", "aria-label", "label"];

impl Gen {
    fn error(&self, pos: &Pos, msg: impl std::fmt::Display) -> syn::Error {
        syn::Error::new(self.span, format!("{}:{pos}: {msg}", self.file))
    }

    /// The expression `{src}`, at `pos`, as a placeholder for [`generated`] to replace with
    /// its code.
    fn placed(&mut self, src: &str, pos: &Pos) -> syn::Result<Tokens> {
        let e = self.expr(src, pos)?;
        Ok(self.place(quote! { (#e) }, pos, src))
    }

    /// A placeholder for `code`, from `{src}` at `pos`.
    fn place(&mut self, code: Tokens, pos: &Pos, src: &str) -> Tokens {
        self.place_as(code, pos, &format!("{{{src}}}"))
    }

    /// A placeholder for `code`, from `src` (which isn't an expression alone) at `pos`.
    fn place_as(&mut self, code: Tokens, pos: &Pos, src: &str) -> Tokens {
        let id = placeholder(self.lines.len());
        let src = src.split_whitespace().collect::<Vec<_>>().join(" ");
        self.lines.push(Line { code: code.to_string(), place: format!("{}:{pos} {src}", self.file) });
        id.parse().expect("a placeholder is an identifier")
    }

    fn expr(&self, src: &str, pos: &Pos) -> syn::Result<Expr> {
        let mut e = syn::parse_str::<Expr>(&assigns(src)).map_err(|e| self.error(pos, format!("{e} in {{{src}}}")))?;
        let mut t = Translate { catalog: self.catalog.as_deref(), errors: Vec::new() };
        t.visit_expr_mut(&mut e);
        match t.errors.first() {
            Some(err) => Err(self.error(pos, err)),
            None => Ok(e),
        }
    }

    /// In a translated crate, text people read must come from the catalogue.
    fn check_text(&self, text: &str, pos: &Pos) -> syn::Result<()> {
        if self.strict && has_words(text) {
            return Err(self.error(pos, format!("{:?} is text in a translated crate: put it in locales/ and write {{t(\"key\")}}", text.trim())));
        }
        Ok(())
    }

    fn statics_ident(&mut self) -> syn::Ident {
        self.next += 1;
        format_ident!("__CATALOGUE_STATICS_{}", self.next)
    }

    /// A `Rendered` for these nodes.
    fn block<'n>(&mut self, nodes: impl IntoIterator<Item = &'n Node>) -> syn::Result<Tokens> {
        let rv = crate::krate();
        let mut b = Block::default();
        for n in nodes {
            if let Node::Text(t) = n {
                self.check_text(t, &Pos { line: 0, col: 0 })?;
            }
            self.node(&mut b, n)?;
        }
        let (statics, dyns) = b.finish();
        let id = self.statics_ident();
        Ok(quote! {{
            static #id: &[&str] = &[#(#statics),*];
            #rv::Rendered::new(#id, ::std::vec![#(#dyns),*])
        }})
    }

    fn node(&mut self, b: &mut Block, n: &Node) -> syn::Result<()> {
        let rv = crate::krate();
        match n {
            Node::Text(t) => b.text(t),
            Node::Expr(src, pos) => {
                let e = self.placed(src, pos)?;
                b.slot(quote! { #rv::ToDynamic::to_dynamic(&(#e), lang) });
            }
            Node::Element(el) => {
                if el.is_slot() {
                    return Err(self.error(&el.pos, format!("<{}> is a slot: it goes directly within the tag of a component that has it", el.name)));
                }
                if el.special(":for").is_some() {
                    let ts = self.for_element(el)?;
                    b.slot(ts);
                } else if let Some((cond, pos)) = el.special(":if") {
                    let cond = self.placed(cond, pos)?;
                    let inner = self.element_block(el)?;
                    b.slot(quote! {
                        if #cond { #rv::Dynamic::Nested(#inner) } else { #rv::Dynamic::Text(::std::string::String::new()) }
                    });
                } else if el.special(":key").is_some() {
                    return Err(self.error(&el.pos, ":key goes with :for"));
                } else if el.special(":let").is_some() && !takes_pattern(el) {
                    let inner = self.element_block(el)?;
                    b.slot(quote! { #rv::Dynamic::Nested(#inner) });
                } else {
                    self.element(b, el)?;
                }
            }
        }
        Ok(())
    }

    /// The element itself as its own `Rendered` (for `:if` and `:let`).
    fn element_block(&mut self, el: &Element) -> syn::Result<Tokens> {
        let rv = crate::krate();
        let bind = self.let_stmt(el)?;
        let mut b = Block::default();
        self.element(&mut b, el)?;
        let (statics, dyns) = b.finish();
        let id = self.statics_ident();
        Ok(quote! {{
            #bind
            static #id: &[&str] = &[#(#statics),*];
            #rv::Rendered::new(#id, ::std::vec![#(#dyns),*])
        }})
    }

    /// `:let={f = @forms.get("deposit")}` → `let f = self.forms.get("deposit");`,
    /// which the element's attributes and children can use.
    fn let_stmt(&mut self, el: &Element) -> syn::Result<Tokens> {
        let Some((src, pos)) = el.special(":let").filter(|_| !takes_pattern(el)) else { return Ok(quote! {}) };
        let stmt = format!("let {};", assigns(src));
        let local: syn::Stmt = syn::parse_str(&stmt).map_err(|e| self.error(pos, format!("{e}: :let needs `name = expression`, not {{{src}}}")))?;
        match &local {
            syn::Stmt::Local(l) if l.init.is_some() => Ok(self.place(quote! { #local }, pos, src)),
            _ => Err(self.error(pos, format!(":let needs `name = expression`, not {{{src}}}"))),
        }
    }

    /// `<tr :for={row <- @rows} :key={row.id} :if={row.shown}>`: a list,
    /// with the element as each entry's template.
    fn for_element(&mut self, el: &Element) -> syn::Result<Tokens> {
        let rv = crate::krate();
        let (src, pos) = el.special(":for").expect("checked");
        let (pat_src, iter_src) = split_for(src).ok_or_else(|| self.error(pos, format!(":for needs `pattern <- iterable`, not {{{src}}}")))?;
        let pat = syn::parse::Parser::parse_str(Pat::parse_single, &assigns(pat_src)).map_err(|e| self.error(pos, format!("{e} in the pattern {pat_src:?}")))?;
        let iter = self.expr(iter_src, pos)?;
        // A field or variable is borrowed, so `row <- @rows` does not move out
        // of self; `.into_iter()` auto-dereferences, so `&[T]` fields work too.
        let iter = match &iter {
            Expr::Field(_) | Expr::Path(_) => quote! { (&(#iter)).into_iter() },
            _ => quote! { (#iter) },
        };
        let iter = self.place(iter, pos, iter_src);
        let filter = match el.special(":if") {
            Some((c, p)) => {
                let c = self.placed(c, p)?;
                quote! { if !(#c) { continue; } }
            }
            None => quote! {},
        };
        let (keys_init, key_push, keys) = match el.special(":key") {
            Some((k, p)) => {
                let k = self.placed(k, p)?;
                (
                    quote! { let mut __haplak_view_keys = ::std::vec::Vec::new(); },
                    quote! {
                        let __haplak_view_key = ::std::string::ToString::to_string(&(#k));
                        __haplak_view_keys.push(__haplak_view_key.clone());
                    },
                    quote! { ::std::option::Option::Some(__haplak_view_keys) },
                )
            }
            None => (quote! {}, quote! {}, quote! { ::std::option::Option::None }),
        };
        let bind = self.let_stmt(el)?;
        let mut b = Block::default();
        self.loops += 1;
        self.element(&mut b, el)?;
        self.loops -= 1;
        let (statics, dyns) = b.finish();
        let id = self.statics_ident();
        Ok(quote! {{
            static #id: &[&str] = &[#(#statics),*];
            let mut __haplak_view_entries = ::std::vec::Vec::new();
            #keys_init
            for #pat in #iter {
                #filter
                #bind
                #key_push
                __haplak_view_entries.push(::std::vec![#(#dyns),*]);
            }
            #rv::Dynamic::List(#rv::Comprehension::new(#id, __haplak_view_entries, #keys))
        }})
    }

    /// `<li :for={(id, order) <- @orders} id={id}>` in an element with `phx-update="stream"`: a
    /// stream's new entries.
    fn stream_element(&mut self, el: &Element) -> syn::Result<Tokens> {
        let rv = crate::krate();
        let (src, pos) = el.special(":for").expect("checked");
        if let Some((_, pos)) = [":if", ":key"].iter().find_map(|s| el.special(s)) {
            return Err(self.error(pos, "a stream's entries are all shown, each by its id: they take no :if or :key"));
        }
        if !has_attr(el, "id") {
            return Err(self.error(&el.pos, format!("a stream's entry needs the id that comes with it: <{} :for={{(id, entry) <- ...}} id={{id}}>", el.name)));
        }
        let (pat_src, stream_src) = split_for(src).ok_or_else(|| self.error(pos, format!(":for needs `(id, entry) <- stream`, not {{{src}}}")))?;
        let pat = syn::parse::Parser::parse_str(Pat::parse_single, &assigns(pat_src)).map_err(|e| self.error(pos, format!("{e} in the pattern {pat_src:?}")))?;
        let stream = self.placed(stream_src, pos)?;
        let bind = self.let_stmt(el)?;
        let mut b = Block::default();
        self.loops += 1;
        self.element(&mut b, el)?;
        self.loops -= 1;
        let (statics, dyns) = b.finish();
        let id = self.statics_ident();
        Ok(quote! {{
            static #id: &[&str] = &[#(#statics),*];
            let __haplak_view_stream: &#rv::Stream<_> = &#stream;
            let mut __haplak_view_entries = ::std::vec::Vec::new();
            for #pat in __haplak_view_stream.entries() {
                #bind
                __haplak_view_entries.push(::std::vec![#(#dyns),*]);
            }
            #rv::Dynamic::List(#rv::Comprehension::stream(#id, __haplak_view_entries, __haplak_view_stream.part()))
        }})
    }

    /// The element's HTML (or component call) into `b`, ignoring `:if`,
    /// `:for` and `:key`, which the caller has dealt with.
    fn element(&mut self, b: &mut Block, el: &Element) -> syn::Result<()> {
        let rv = crate::krate();
        if el.is_component() {
            if let Some(word) = el.word() {
                return Err(self.error(&el.pos, format!("{word} goes on an element, and <{}> is a component: put it in the component's own template, or on an element around it", el.name)));
            }
            let call = self.component(el)?;
            b.slot(call);
            return Ok(());
        }
        b.text(&format!("<{}", el.name));
        if let Some(word) = el.word() {
            self.effects(b, el, word)?;
        }
        for a in &el.attrs {
            match a {
                Attr::Static { name, .. } if WORDS.contains(&name.as_str()) => {}
                Attr::Static { name, value: Some(v) } => {
                    if READ_ATTRS.contains(&name.as_str()) {
                        self.check_text(v, &el.pos)?;
                    }
                    b.text(&format!(" {name}={v}"))
                }
                Attr::Static { name, value: None } => b.text(&format!(" {name}")),
                Attr::Dynamic { name, .. } if name.starts_with(':') => {
                    if !matches!(name.as_str(), ":if" | ":for" | ":key" | ":let") {
                        return Err(self.error(&el.pos, format!("unknown special attribute {name}")));
                    }
                }
                Attr::Dynamic { name, expr, pos } => {
                    let e = self.placed(expr, pos)?;
                    b.slot(quote! { #rv::AttrValue::attr(&(#e), #name) });
                }
                Attr::Spread { .. } => self.extra(b, a)?,
            }
        }
        b.text(">");
        if el.void {
            return Ok(());
        }
        let raw = matches!(el.name.as_str(), "script" | "style");
        let streams = el.attrs.iter().any(|a| matches!(a, Attr::Static { name, value: Some(v) } if name == "phx-update" && v[1..v.len() - 1] == *"stream"));
        if streams && !has_attr(el, "id") {
            return Err(self.error(&el.pos, "an element with phx-update=\"stream\" needs an id"));
        }
        for c in &el.children {
            if let (Node::Text(t), false) = (c, raw) {
                self.check_text(t, &el.pos)?;
            }
            match c {
                Node::Element(entry) if streams && entry.special(":for").is_some() => {
                    let ts = self.stream_element(entry)?;
                    b.slot(ts);
                }
                _ => self.node(b, c)?,
            }
        }
        b.text(&format!("</{}>", el.name));
        Ok(())
    }

    /// The attributes that `:animate` and `:highlight` put on an element: `data-haplak-animate` and
    /// `data-haplak-highlight`, which say what it does (haplak-view's `app.js` does it); for one
    /// that's animated, `phx-remove`; and for one that comes and goes, an id, unless it has its
    /// own. By that the browser knows which is which: without them it goes by their order, so the
    /// last row of a list would seem to be the new one.
    fn effects(&mut self, b: &mut Block, el: &Element, word: &str) -> syn::Result<()> {
        let rv = crate::krate();
        let (row, comes) = (el.special(":for").is_some(), el.special(":if").is_some());
        if !row && !comes {
            if el.says(ANIMATE) {
                let msg = format!("{ANIMATE} opens and folds what comes and goes, so it needs a :for or an :if: to light this <{}> as its text changes, write {HIGHLIGHT}", el.name);
                return Err(self.error(&el.pos, msg));
            }
            if el.void {
                return Err(self.error(&el.pos, format!("{HIGHLIGHT} shows that an element's text has changed, and <{}> has none", el.name)));
            }
            b.text(" data-haplak-highlight=\"value\"");
            return Ok(());
        }
        if el.says(ANIMATE) && has_attr(el, "phx-remove") {
            return Err(self.error(&el.pos, format!("{ANIMATE} writes phx-remove itself: use one or the other")));
        }
        if !has_attr(el, "id") {
            // A list within a list has the same keys again for each entry of the outer one.
            if self.loops > usize::from(row) {
                return Err(self.error(
                    &el.pos,
                    format!("{word} needs an id here, as this <{}> is within something that may be drawn several times: id={{format!(\"tag-{{}}-{{}}\", post.id, tag.id)}}, say", el.name),
                ));
            }
            if row && el.special(":key").is_none() {
                return Err(self.error(&el.pos, format!("{word} on a list needs a :key, which says which entry is which: :key={{row.id}}, say")));
            }
            self.named += 1;
            b.text(&format!(" id=\"{}-{}", self.owner, self.named));
            if row {
                b.text("-");
                b.slot(quote! { #rv::Dynamic::Text(#rv::pure::animate::id_part(&__haplak_view_key)) });
            }
            b.text("\"");
        }
        let kind = if row { "row" } else { "both" };
        if el.says(ANIMATE) {
            b.text(&format!(" data-haplak-animate=\"{kind}\" phx-remove='{REMOVE}'"));
        }
        if el.says(HIGHLIGHT) {
            b.text(&format!(" data-haplak-highlight=\"{kind}\""));
        }
        Ok(())
    }

    /// `<.name a={x} b="y">inner</.name>` → `Name::__props().a(x).b("y").inner(..).__build()`,
    /// rendered.
    fn component(&mut self, el: &Element) -> syn::Result<Tokens> {
        let rv = crate::krate();
        let name = &el.name[1..];
        match name {
            "input" => return self.input(el),
            "form" => return self.form(el),
            "navigate" | "patch" => return self.link(el, name),
            "live_component" => return self.live_component(el),
            "async_result" => return self.async_result(el),
            "inputs_for" => return self.inputs_for(el),
            _ => {}
        }
        let ty: syn::Path = match name {
            "form_problem" => syn::parse_quote!(#rv::FormProblem),
            "flash_group" => syn::parse_quote!(#rv::FlashGroup),
            "live_file_input" => syn::parse_quote!(#rv::LiveFileInput),
            "live_img_preview" => syn::parse_quote!(#rv::LiveImgPreview),
            "focus_wrap" => syn::parse_quote!(#rv::FocusWrap),
            "portal" => syn::parse_quote!(#rv::Portal),
            _ => {
                let mut segs: Vec<String> = name.split("::").map(String::from).collect();
                let last = segs.pop().unwrap_or_default();
                segs.push(camel(&last));
                syn::parse_str(&segs.join("::")).map_err(|e| self.error(&el.pos, format!("{e} in the component name {name:?}")))?
            }
        };
        let mut calls = Vec::new();
        let mut given = std::collections::HashSet::new();
        for a in &el.attrs {
            let (name, value, pos, src) = match a {
                Attr::Dynamic { name, .. } if name.starts_with(':') => continue,
                Attr::Spread { expr, pos } => {
                    let e = self.expr(expr, pos)?;
                    calls.push(self.place(quote! { .__attrs(&(#e)) }, pos, expr));
                    continue;
                }
                Attr::Dynamic { name, expr, pos } => {
                    let e = self.expr(expr, pos)?;
                    (name, quote! { (#e) }, pos, format!("{name}={{{expr}}}"))
                }
                Attr::Static { name, value: Some(v) } => {
                    let s = plain(&v[1..v.len() - 1]);
                    (name, quote! { #s }, &el.pos, format!("{name}={v}"))
                }
                Attr::Static { name, value: None } => (name, quote! { true }, &el.pos, name.clone()),
            };
            if !given.insert(name.clone()) {
                return Err(self.error(pos, format!("<{}> has {name} twice", el.name)));
            }
            let call = match field(name) {
                Some(f) => quote! { .#f(#value) },
                None => quote! { .__attr(#name, #value) },
            };
            calls.push(self.place_as(call, pos, &src));
        }
        // The slots come after every attribute, so that what they're passed is known by then.
        let (slots, inner): (Vec<&Node>, Vec<&Node>) = el.children.iter().partition(|n| matches!(n, Node::Element(e) if e.is_slot()));
        for n in &slots {
            if let Node::Element(slot) = n {
                calls.push(self.slot(slot)?);
            }
        }
        let blank = inner.iter().all(|n| matches!(n, Node::Text(t) if t.trim().is_empty()));
        if !el.self_closed && (slots.is_empty() || !blank) {
            let inner = self.block(inner)?;
            calls.push(quote! { .inner(#inner) });
        }
        calls.push(self.place_as(quote! { .__build() }, &el.pos, &format!("<{}>", el.name)));
        Ok(quote! {{
            use #rv::GlobalAttrs as _;
            #rv::Dynamic::Nested(#rv::Template::render(&#ty::__props() #(#calls)*, cx))
        }})
    }

    /// `<:col :let={row} :if={cond} label="Name">block</:col>` → `.col(cond, attrs, |row| block)`.
    fn slot(&mut self, el: &Element) -> syn::Result<Tokens> {
        let rv = crate::krate();
        let name = &el.name[1..];
        let method = field(name).ok_or_else(|| self.error(&el.pos, format!("{name:?} is not a slot's name")))?;
        let (mut cond, mut attrs) = (quote! { true }, Vec::new());
        if let Some(word) = el.word() {
            return Err(self.error(&el.pos, format!("a slot takes :let and :if, not {word}: put it on an element within")));
        }
        for a in &el.attrs {
            match a {
                Attr::Dynamic { name, .. } if name == ":let" => {}
                Attr::Dynamic { name, expr, pos } if name == ":if" => cond = self.placed(expr, pos)?,
                Attr::Dynamic { name, pos, .. } if name.starts_with(':') => return Err(self.error(pos, format!("a slot takes :let and :if, not {name}"))),
                Attr::Dynamic { name, expr, pos } => {
                    let e = self.placed(expr, pos)?;
                    attrs.push(quote! { (#name, #rv::text_of(&(#e), lang)) });
                }
                Attr::Static { name, value: Some(v) } => {
                    if READ_ATTRS.contains(&name.as_str()) {
                        self.check_text(v, &el.pos)?;
                    }
                    let s = plain(&v[1..v.len() - 1]);
                    attrs.push(quote! { (#name, ::std::string::String::from(#s)) });
                }
                Attr::Static { name, value: None } => attrs.push(quote! { (#name, ::std::string::String::from("true")) }),
                Attr::Spread { pos, .. } => return Err(self.error(pos, "a slot's attributes are given by name")),
            }
        }
        let pat = self.pattern(el)?;
        self.loops += 1;
        let block = self.block(&el.children)?;
        self.loops -= 1;
        let method = self.place_as(quote! { .#method }, &el.pos, &format!("<{}>", el.name));
        Ok(quote! { #method(#cond, ::std::vec![#(#attrs),*], |#pat| #block) })
    }

    /// `:let={row}` where something is passed to the block: a pattern for it, else `_`.
    fn pattern(&mut self, el: &Element) -> syn::Result<Tokens> {
        let Some((src, pos)) = el.special(":let") else { return Ok(quote! { _ }) };
        let pat = syn::parse::Parser::parse_str(Pat::parse_single, src).map_err(|e| self.error(pos, format!("{e} in the pattern {src:?}: <{}>'s :let is a name for what its block is given", el.name)))?;
        Ok(quote! { #pat })
    }

    /// One attribute of a built-in component, as code: `{expr}`, or its text.
    fn given(&mut self, a: &Attr) -> syn::Result<Tokens> {
        match a {
            Attr::Dynamic { expr, pos, .. } | Attr::Spread { expr, pos } => self.placed(expr, pos),
            Attr::Static { value: Some(v), .. } => {
                let s = plain(&v[1..v.len() - 1]);
                Ok(quote! { #s })
            }
            Attr::Static { value: None, .. } => Ok(quote! { true }),
        }
    }

    /// `<.live_component kind={QuickView} id="quick" assigns={@chosen}/>`.
    fn live_component(&mut self, el: &Element) -> syn::Result<Tokens> {
        let rv = crate::krate();
        let (mut kind, mut id, mut assigns) = (None, None, quote! { () });
        for a in &el.attrs {
            match a {
                Attr::Dynamic { name, .. } if name.starts_with(':') => {}
                Attr::Dynamic { name, expr, pos } if name == "kind" => {
                    let ty: syn::Type = syn::parse_str(expr).map_err(|e| self.error(pos, format!("{e}: kind is the component's type, kind={{QuickView}}")))?;
                    kind = Some(self.place(quote! { #ty }, pos, expr));
                }
                Attr::Dynamic { name, .. } | Attr::Static { name, value: Some(_) } if name == "id" => id = Some(self.given(a)?),
                Attr::Dynamic { name, expr, pos } if name == "assigns" => {
                    let e = self.expr(expr, pos)?;
                    assigns = self.place(quote! { ::core::clone::Clone::clone(&(#e)) }, pos, expr);
                }
                _ => return Err(self.error(&el.pos, "<.live_component> takes kind={Type}, id and assigns={...}: put what else it needs in its assigns")),
            }
        }
        if !el.self_closed && !el.children.iter().all(|n| matches!(n, Node::Text(t) if t.trim().is_empty())) {
            return Err(self.error(&el.pos, "<.live_component> takes no inner block: write <.live_component .../>"));
        }
        let kind = kind.ok_or_else(|| self.error(&el.pos, "<.live_component> needs kind={Type}, the component's type"))?;
        let id = id.ok_or_else(|| self.error(&el.pos, "<.live_component> needs an id, its own among those of its kind on the page"))?;
        Ok(quote! { #rv::live_component::<_, #kind>(#id, #assigns) })
    }

    /// `<.async_result :let={dns} value={@dns}>`, with its slots `<:loading>` and
    /// `<:failed :let={why}>`.
    fn async_result(&mut self, el: &Element) -> syn::Result<Tokens> {
        let rv = crate::krate();
        let value = el.attrs.iter().find(|a| matches!(a, Attr::Dynamic { name, .. } if name == "value")).ok_or_else(|| self.error(&el.pos, "<.async_result> needs value={...}, an AsyncResult"))?;
        if el.attrs.iter().any(|a| !matches!(a, Attr::Dynamic { name, .. } if name == "value" || name.starts_with(':'))) {
            return Err(self.error(&el.pos, "<.async_result> takes :let and value={...}"));
        }
        let value = self.given(value)?;
        let pat = self.pattern(el)?;
        let (slots, inner): (Vec<&Node>, Vec<&Node>) = el.children.iter().partition(|n| matches!(n, Node::Element(e) if e.is_slot()));
        let inner = self.block(inner)?;
        let mut loading = quote! { #rv::Dynamic::Text(::std::string::String::new()) };
        let mut failed = (quote! { __haplak_view_why }, quote! { #rv::Dynamic::Nested(#rv::pure::template::failed(__haplak_view_why, cx)) });
        for n in slots {
            let Node::Element(slot) = n else { continue };
            let block = self.block(&slot.children)?;
            let block = quote! { #rv::Dynamic::Nested(#block) };
            match slot.name.as_str() {
                ":loading" => loading = block,
                ":failed" => failed = (self.pattern(slot)?, block),
                other => return Err(self.error(&slot.pos, format!("<.async_result> has the slots <:loading> and <:failed>, not <{other}>"))),
            }
        }
        let (why, failed) = failed;
        Ok(quote! {{
            let __haplak_view_result = &#value;
            if let ::std::option::Option::Some(#pat) = __haplak_view_result.ok() {
                #rv::Dynamic::Nested(#inner)
            } else if let ::std::option::Option::Some(#why) = __haplak_view_result.error() {
                #failed
            } else {
                #loading
            }
        }})
    }

    /// `<.inputs_for :let={line} form={@form} name="lines">`: its block for each of a form's
    /// items, each a form whose inputs are the item's.
    fn inputs_for(&mut self, el: &Element) -> syn::Result<Tokens> {
        let rv = crate::krate();
        let (mut form, mut name) = (None, None);
        for a in &el.attrs {
            match a {
                Attr::Dynamic { name, .. } if name.starts_with(':') => {}
                Attr::Dynamic { name: n, .. } if n == "form" => form = Some(self.given(a)?),
                Attr::Dynamic { name: n, .. } | Attr::Static { name: n, value: Some(_) } if n == "name" => name = Some(self.given(a)?),
                _ => return Err(self.error(&el.pos, "<.inputs_for> takes :let, form={...} and name=\"...\"")),
            }
        }
        let form = form.ok_or_else(|| self.error(&el.pos, "<.inputs_for> needs form={...}"))?;
        let name = name.ok_or_else(|| self.error(&el.pos, "<.inputs_for> needs name=\"...\""))?;
        let pat = self.pattern(el)?;
        let mut b = Block::default();
        // So that an item is still one when nothing else of it is sent (an unticked box, say).
        b.text("<input type=\"hidden\" name=\"");
        b.slot(quote! { #rv::Dynamic::Text(#rv::escape(&__haplak_view_item.input_name("_index"))) });
        b.text("\" value=\"");
        b.slot(quote! { #rv::Dynamic::Text(__haplak_view_index.clone()) });
        b.text("\">");
        self.loops += 1;
        for c in &el.children {
            if let Node::Text(t) = c {
                self.check_text(t, &el.pos)?;
            }
            self.node(&mut b, c)?;
        }
        self.loops -= 1;
        let (statics, dyns) = b.finish();
        let id = self.statics_ident();
        Ok(quote! {{
            static #id: &[&str] = &[#(#statics),*];
            let (mut __haplak_view_entries, mut __haplak_view_keys) = (::std::vec::Vec::new(), ::std::vec::Vec::new());
            for __haplak_view_item in #form.items(#name) {
                let __haplak_view_index = ::std::string::ToString::to_string(&__haplak_view_item.index());
                let #pat = &__haplak_view_item;
                __haplak_view_entries.push(::std::vec![#(#dyns),*]);
                __haplak_view_keys.push(__haplak_view_index);
            }
            #rv::Dynamic::List(#rv::Comprehension::new(#id, __haplak_view_entries, ::std::option::Option::Some(__haplak_view_keys)))
        }})
    }
}

impl Gen {
    /// `<.input form={f} name="amount" label="Amount, £" required/>`: the
    /// built-in input, whose other attributes go on the `<input>` (as
    /// HEEx's `:global` attributes do).
    fn input(&mut self, el: &Element) -> syn::Result<Tokens> {
        let rv = crate::krate();
        if !el.self_closed {
            return Err(self.error(&el.pos, "<.input> takes no inner block: write <.input .../>"));
        }
        let (mut form, mut name, mut label) = (None, None, quote! { ::std::option::Option::None });
        let mut b = Block::default();
        for a in &el.attrs {
            match a {
                Attr::Dynamic { name: n, .. } if n.starts_with(':') => {}
                Attr::Dynamic { name: n, expr, pos } if matches!(n.as_str(), "form" | "name" | "label") => {
                    let e = self.placed(expr, pos)?;
                    match n.as_str() {
                        "form" => form = Some(quote! { #e }),
                        "name" => name = Some(quote! { #e }),
                        _ => label = quote! { ::std::option::Option::Some(::std::convert::AsRef::<str>::as_ref(&(#e))) },
                    }
                }
                Attr::Dynamic { .. } | Attr::Spread { .. } => self.extra(&mut b, a)?,
                Attr::Static { name: n, value } => match (n.as_str(), value) {
                    ("form", _) => return Err(self.error(&el.pos, "<.input form={...}> takes the form as an expression")),
                    ("name", Some(v)) => {
                        let s = &v[1..v.len() - 1];
                        name = Some(quote! { #s });
                    }
                    ("label", Some(v)) => {
                        self.check_text(v, &el.pos)?;
                        let s = &v[1..v.len() - 1];
                        label = quote! { ::std::option::Option::Some(#s) };
                    }
                    _ => self.extra(&mut b, a)?,
                },
            }
        }
        let form = form.ok_or_else(|| self.error(&el.pos, "<.input> needs form={...}"))?;
        let name = name.ok_or_else(|| self.error(&el.pos, "<.input> needs name=\"...\""))?;
        let (statics, dyns) = b.finish();
        let id = self.statics_ident();
        Ok(quote! {
            #rv::Dynamic::Nested(#rv::Template::render(&#rv::Input {
                form: #form,
                name: #name,
                label: #label,
                attrs: {
                    static #id: &[&str] = &[#(#statics),*];
                    #rv::Rendered::new(#id, ::std::vec![#(#dyns),*])
                },
            }, cx))
        })
    }
}

impl Gen {
    /// `<.navigate to="/x" class="logo">inner</.navigate>`, and `<.patch>`
    /// likewise: a live link, whose other attributes go on the `<a>`, but for
    /// `replace` (or `replace={bool}`), which is about the browser's history.
    fn link(&mut self, el: &Element, name: &str) -> syn::Result<Tokens> {
        let rv = crate::krate();
        let ty: syn::Path = if name == "navigate" { syn::parse_quote!(#rv::Navigate) } else { syn::parse_quote!(#rv::Patch) };
        let mut to = None;
        let mut replace = quote! { false };
        let mut b = Block::default();
        for a in &el.attrs {
            match a {
                Attr::Dynamic { name: n, .. } if n.starts_with(':') => {}
                Attr::Dynamic { name: n, expr, pos } if n == "to" => {
                    let e = self.placed(expr, pos)?;
                    to = Some(quote! { #e });
                }
                Attr::Static { name: n, value: Some(v) } if n == "to" => {
                    let s = &v[1..v.len() - 1];
                    to = Some(quote! { #s });
                }
                Attr::Dynamic { name: n, expr, pos } if n == "replace" => {
                    let e = self.placed(expr, pos)?;
                    replace = quote! { #e };
                }
                Attr::Static { name: n, value } if n == "replace" => {
                    if value.is_some() {
                        return Err(self.error(&el.pos, format!("<.{name}>'s replace takes no text: write replace, or replace={{...}} with a bool")));
                    }
                    replace = quote! { true };
                }
                _ => self.extra(&mut b, a)?,
            }
        }
        let to = to.ok_or_else(|| self.error(&el.pos, format!("<.{name}> needs to=\"...\" or to={{...}}")))?;
        let inner = if el.self_closed { quote! { #rv::Rendered::fixed(&[""]) } } else { self.block(&el.children)? };
        let (statics, dyns) = b.finish();
        let id = self.statics_ident();
        Ok(quote! {
            #rv::Dynamic::Nested(#rv::Template::render(&#ty {
                to: #to,
                replace: #replace,
                attrs: {
                    static #id: &[&str] = &[#(#statics),*];
                    #rv::Rendered::new(#id, ::std::vec![#(#dyns),*])
                },
                inner: #inner,
            }, cx))
        })
    }

    /// `<.form action={paths::login()} class="login">inner</.form>`: a form
    /// that posts to `action`, with the page's CSRF token, unless its `method`
    /// is another.  Its other attributes go on the `<form>`.
    fn form(&mut self, el: &Element) -> syn::Result<Tokens> {
        let rv = crate::krate();
        let method = el.attrs.iter().find_map(|a| match a {
            Attr::Static { name, value } if name == "method" => Some(value.as_deref().map_or("", |v| &v[1..v.len() - 1])),
            Attr::Dynamic { name, .. } if name == "method" => Some("{"),
            _ => None,
        });
        if method == Some("{") {
            return Err(self.error(&el.pos, "<.form>'s method must be text, as only a post carries a CSRF token"));
        }
        let posts = method.is_none_or(|m| m.eq_ignore_ascii_case("post")) && el.attrs.iter().any(|a| matches!(a, Attr::Static { name, .. } | Attr::Dynamic { name, .. } if name == "action"));
        let mut action = quote! { ::std::option::Option::None };
        let mut b = Block::default();
        for a in &el.attrs {
            match a {
                Attr::Dynamic { name, .. } if name.starts_with(':') => {}
                Attr::Static { name, .. } if posts && name == "method" => {}
                Attr::Dynamic { name, expr, pos } if posts && name == "action" => {
                    let e = self.placed(expr, pos)?;
                    action = quote! { ::std::option::Option::Some(::std::string::ToString::to_string(&(#e))) };
                }
                Attr::Static { name, value } if posts && name == "action" => {
                    let s = value.as_deref().map_or("", |v| &v[1..v.len() - 1]);
                    action = quote! { ::std::option::Option::Some(::std::string::String::from(#s)) };
                }
                _ => {
                    if let Attr::Static { name, value: Some(v) } = a
                        && READ_ATTRS.contains(&name.as_str())
                    {
                        self.check_text(v, &el.pos)?;
                    }
                    self.extra(&mut b, a)?;
                }
            }
        }
        for c in &el.children {
            if let Node::Text(t) = c {
                self.check_text(t, &el.pos)?;
            }
        }
        let inner = if el.self_closed { quote! { #rv::Rendered::fixed(&[""]) } } else { self.block(&el.children)? };
        let (statics, dyns) = b.finish();
        let id = self.statics_ident();
        Ok(quote! {
            #rv::Dynamic::Nested(#rv::Template::render(&#rv::FormElement {
                action: #action,
                attrs: {
                    static #id: &[&str] = &[#(#statics),*];
                    #rv::Rendered::new(#id, ::std::vec![#(#dyns),*])
                },
                inner: #inner,
            }, cx))
        })
    }

    /// An attribute a built-in component passes on to its element, as
    /// HEEx's `:global` attributes are.
    fn extra(&mut self, b: &mut Block, a: &Attr) -> syn::Result<()> {
        let rv = crate::krate();
        match a {
            Attr::Dynamic { name: n, expr, pos } => {
                let e = self.placed(expr, pos)?;
                b.slot(quote! { #rv::AttrValue::attr(&(#e), #n) });
            }
            Attr::Static { name: n, value: Some(v) } => b.text(&format!(" {n}={v}")),
            Attr::Static { name: n, value: None } => b.text(&format!(" {n}")),
            Attr::Spread { expr, pos } => {
                let e = self.expr(expr, pos)?;
                let e = self.place(quote! { #rv::Attrs::to_dynamic(&(#e)) }, pos, expr);
                b.slot(quote! { #e });
            }
        }
        Ok(())
    }
}

/// The built-in components whose `:let` names what their block is given.
fn takes_pattern(el: &Element) -> bool {
    matches!(el.name.as_str(), ".async_result" | ".inputs_for")
}

fn has_attr(el: &Element, wanted: &str) -> bool {
    el.attrs.iter().any(|a| matches!(a, Attr::Static { name, .. } | Attr::Dynamic { name, .. } if name == wanted))
}

/// An attribute's text, as a component is given it: without HTML's character references.
fn plain(text: &str) -> String {
    text.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&#39;", "'").replace("&amp;", "&")
}

/// `HomePage` as `home-page`, for an id.
fn dashed(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        if c.is_uppercase() && !out.is_empty() {
            out.push('-');
        }
        out.extend(c.to_lowercase());
    }
    out
}

fn camel(s: &str) -> String {
    s.split('_').filter(|p| !p.is_empty()).map(|p| p[..1].to_ascii_uppercase() + &p[1..]).collect()
}

fn field(name: &str) -> Option<syn::Ident> {
    syn::parse_str::<syn::Ident>(name).ok()
}
