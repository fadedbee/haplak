//! `query!`. It finds the model after `FROM` and calls that model's hidden macro (see
//! `described.rs`), passing the query and the path of `__query_expand`, which gets the model's
//! description with it. That parses the query and plans it (with haplak-db-query, as the
//! console does), and expands to a `Query` built from the calls the plan stands for.
//!
//! Every value is turned into its field's or key's type by a function of haplak-db's
//! (`__query::field`, `__query::key`), so a wrong one is an error at the value; every field is
//! read as `r.field` from the model's own type, so a misspelt one is rustc's own error, and
//! rust-analyzer completes field names inside a query.

use crate::described::{parse_described, Described};
use haplak_db_query::{self as q, Access, Agg, Aggregate, CmpOp, Count, Dialect, Expr, FieldRef, GroupItem, IndexOn, KeyRef, Literal, OrderPlan, Plan, Projection, Tok, TokKind, Value};
use proc_macro2::{Delimiter, Ident, Spacing, Span, TokenStream, TokenTree};
use quote::{quote, quote_spanned, ToTokens};
use std::collections::BTreeSet;

/// `query!`: `Model! { {path::__query_expand} [Joined; Models] query }`, the `FROM` model's
/// hidden macro called with the paths of the models it joins, whose descriptions
/// `__query_expand` then gathers.
pub(crate) fn query(input: TokenStream) -> TokenStream {
    let toks: Vec<TokenTree> = input.clone().into_iter().collect();
    let Some(path) = path_after(&toks, "FROM").into_iter().next() else {
        let at = toks.iter().find(|t| matches!(t, TokenTree::Ident(i) if i == "FROM")).map_or_else(Span::call_site, TokenTree::span);
        return error(at, "a query reads from a model: `FROM Product`");
    };
    let joined = path_after(&toks, "JOIN");
    let db = crate::found_path();
    quote!(#path ! { { #db::__query_expand } [#(#joined);*] #input })
}

/// The path after each `keyword` at the top of the query: `shop::Product`.
fn path_after(toks: &[TokenTree], keyword: &str) -> Vec<TokenStream> {
    let mut out = Vec::new();
    for (at, _) in toks.iter().enumerate().filter(|(_, t)| matches!(t, TokenTree::Ident(i) if i == keyword)) {
        let mut path = TokenStream::new();
        let mut i = at + 1;
        while let Some(TokenTree::Ident(id)) = toks.get(i) {
            path.extend([TokenTree::Ident(id.clone())]);
            match (toks.get(i + 1), toks.get(i + 2)) {
                (Some(TokenTree::Punct(a)), Some(TokenTree::Punct(b))) if a.as_char() == ':' && a.spacing() == Spacing::Joint && b.as_char() == ':' => {
                    path.extend([toks[i + 1].clone(), toks[i + 2].clone()]);
                    i += 3;
                }
                _ => break,
            }
        }
        if !path.is_empty() {
            out.push(path);
        }
    }
    out
}

fn error(at: Span, message: &str) -> TokenStream {
    quote_spanned!(at=> ::core::compile_error!(#message))
}

/// `__query_expand`: `@model { description } { gathered }.. [Models; Still; To; Gather] query`.
/// While models are left to gather, it calls the next one's hidden macro, passing on the
/// descriptions it has (newest first); then it expands the query.
pub(crate) fn expand(input: TokenStream) -> TokenStream {
    let toks: Vec<TokenTree> = input.into_iter().collect();
    let usage = || error(Span::call_site(), "`__query_expand!` is for `query!`");
    let (Some(TokenTree::Punct(_)), Some(TokenTree::Ident(_))) = (toks.first(), toks.get(1)) else { return usage() };
    let mut descriptions = Vec::new();
    let mut i = 2;
    while let Some(TokenTree::Group(g)) = toks.get(i)
        && g.delimiter() == Delimiter::Brace
    {
        descriptions.push(g.clone());
        i += 1;
    }
    let Some(TokenTree::Group(left)) = toks.get(i).filter(|t| matches!(t, TokenTree::Group(g) if g.delimiter() == Delimiter::Bracket)) else { return usage() };
    let rest: TokenStream = toks[i + 1..].iter().cloned().collect();
    let db = crate::found_path();
    // The models still to gather, separated by `;`.
    let mut paths: Vec<TokenStream> = vec![TokenStream::new()];
    for t in left.stream() {
        match &t {
            TokenTree::Punct(p) if p.as_char() == ';' => paths.push(TokenStream::new()),
            _ => paths.last_mut().expect("one at least").extend([t]),
        }
    }
    paths.retain(|p| !p.is_empty());
    if let Some((next, others)) = paths.split_first() {
        return quote!(#next ! { { #db::__query_expand } #(#descriptions)* [#(#others);*] #rest });
    }
    descriptions.reverse();
    let mut ds = Vec::new();
    for g in &descriptions {
        match parse_described(g.stream()) {
            Ok(d) => ds.push(d),
            Err(e) => return e.to_compile_error(),
        }
    }
    let mut lexed = Lexed::default();
    if let Err(e) = lexed.lex(rest) {
        return e.to_compile_error();
    }
    // Each model's path as the query writes it, with its spans.
    let written: Vec<TokenStream> = word_paths(&lexed, "FROM").into_iter().take(1).chain(word_paths(&lexed, "JOIN")).collect();
    let models: Vec<(&Described, TokenStream)> = ds.iter().enumerate().map(|(n, d)| (d, written.get(n).cloned().unwrap_or_else(|| d.ident.to_token_stream()))).collect();
    // A view's rows are read as its model's, then made into views.
    let base = match &ds[0].row {
        Some(_) => {
            let view = &models[0].1;
            quote!(<#view as #db::View>::Of)
        }
        None => models[0].1.clone(),
    };
    let mut g = Gen { models, base, db, lexed: &lexed, lets: Vec::new(), fresh: 0, lists: BTreeSet::new(), tuple: false, viewed: false };
    let parsed = match q::parse(&lexed.toks, Dialect::Macro) {
        Ok(parsed) => parsed,
        // Still read each field it names from the row, so rust-analyzer offers fields as the
        // query is typed (it completes only what expands).
        Err(e) => return g.failed(&e),
    };
    g.lists = list_holes(&parsed);
    if let Some(unknown) = g.unknown_fields(&parsed) {
        return unknown;
    }
    let infos: Vec<q::ModelInfo> = ds.iter().map(|d| d.info.clone()).collect();
    match q::plan(&parsed, &infos) {
        Ok(plan) => g.query(&parsed, &plan),
        Err(e) => g.failed(&e),
    }
}

/// The query's tokens, as haplak-db-query's parser takes them.
#[derive(Default)]
struct Lexed {
    toks: Vec<Tok>,
    /// Each token's span: a `Tok`'s `Span` is its number here.
    spans: Vec<Span>,
    /// Each `{..}`: its tokens, and its span.
    holes: Vec<(TokenStream, Span)>,
}

const PUNCTS: [&str; 13] = ["::", "!=", "<=", ">=", "<>", "(", ")", ",", ".", "*", "=", "<", ">"];

impl Lexed {
    fn push(&mut self, kind: TokKind, at: Span) {
        let n = self.spans.len();
        self.spans.push(at);
        self.toks.push(Tok::new(kind, q::Span::new(n, n + 1)));
    }

    fn lex(&mut self, tokens: TokenStream) -> syn::Result<()> {
        let tts: Vec<TokenTree> = tokens.into_iter().collect();
        let mut i = 0;
        while i < tts.len() {
            match &tts[i] {
                TokenTree::Ident(id) => {
                    let w = id.to_string();
                    self.push(TokKind::Word(w.strip_prefix("r#").unwrap_or(&w).to_string()), id.span());
                }
                TokenTree::Literal(l) => {
                    let kind = literal(l)?;
                    self.push(kind, l.span());
                }
                TokenTree::Group(g) => match g.delimiter() {
                    Delimiter::Parenthesis => {
                        self.push(TokKind::Punct("("), g.span_open());
                        self.lex(g.stream())?;
                        self.push(TokKind::Punct(")"), g.span_close());
                    }
                    Delimiter::Brace => {
                        let index = self.holes.len();
                        self.holes.push((g.stream(), g.span()));
                        self.push(TokKind::Hole { index, text: g.stream().to_string() }, g.span());
                    }
                    Delimiter::Bracket => return Err(syn::Error::new(g.span(), "`[..]` has no meaning in a query")),
                    Delimiter::None => self.lex(g.stream())?,
                },
                TokenTree::Punct(p) => {
                    // `-5`: a number.
                    if p.as_char() == '-'
                        && let Some(TokenTree::Literal(l)) = tts.get(i + 1)
                        && let TokKind::Number(n) = literal(l)?
                    {
                        self.push(TokKind::Number(format!("-{n}")), p.span());
                        i += 2;
                        continue;
                    }
                    let mut text = p.as_char().to_string();
                    let mut last = i;
                    while let (TokenTree::Punct(cur), Some(TokenTree::Punct(next))) = (&tts[last], tts.get(last + 1)) {
                        if cur.spacing() != Spacing::Joint {
                            break;
                        }
                        text.push(next.as_char());
                        last += 1;
                    }
                    match PUNCTS.iter().find(|x| **x == text) {
                        Some(x) => self.push(TokKind::Punct(if *x == "<>" { "!=" } else { x }), p.span()),
                        None => return Err(syn::Error::new(p.span(), format!("`{text}` has no meaning in a query"))),
                    }
                    i = last;
                }
            }
            i += 1;
        }
        Ok(())
    }
}

/// A number or a string.
fn literal(l: &proc_macro2::Literal) -> syn::Result<TokKind> {
    match syn::Lit::new(l.clone()) {
        syn::Lit::Str(s) => Ok(TokKind::Str(s.value())),
        syn::Lit::Int(i) => Ok(TokKind::Number(i.base10_digits().to_string())),
        syn::Lit::Float(f) => Ok(TokKind::Number(f.base10_digits().to_string())),
        syn::Lit::Char(_) => Err(syn::Error::new(l.span(), "strings use double quotes: `\"abc%\"`, not `'abc%'`")),
        _ => Err(syn::Error::new(l.span(), "a value here is a number, a string, or a `{rust_expr}`")),
    }
}

/// The path after each `keyword`, with its spans.
fn word_paths(l: &Lexed, keyword: &str) -> Vec<TokenStream> {
    let mut out = Vec::new();
    for at in l.toks.iter().enumerate().filter(|(_, t)| t.kind == TokKind::Word(keyword.into())).map(|(n, _)| n) {
        let mut path = TokenStream::new();
        let mut i = at + 1;
        while let Some(Tok { kind: TokKind::Word(w), at }) = l.toks.get(i) {
            path.extend(Some(Ident::new(w, l.spans[at.start]).into_token_stream()));
            match l.toks.get(i + 1) {
                Some(Tok { kind: TokKind::Punct("::"), .. }) => {
                    path.extend(quote!(::));
                    i += 2;
                }
                _ => break,
            }
        }
        if !path.is_empty() {
            out.push(path);
        }
    }
    out
}

/// What the expansion is made of.
struct Gen<'a> {
    /// Each model of the query, the `FROM` model first, with its path as written.
    models: Vec<(&'a Described, TokenStream)>,
    /// The model whose rows are read: the `FROM` model, or the one a `FROM` view is of.
    base: TokenStream,
    db: TokenStream,
    lexed: &'a Lexed,
    /// Values made before the query is (each turned into its type).
    lets: Vec<TokenStream>,
    fresh: usize,
    /// The holes that are lists (`IN {list}`).
    lists: BTreeSet<usize>,
    /// Whether the row is a tuple of the models joined (`row.1.name`), not the `FROM` model's
    /// (`row.name`).
    tuple: bool,
    /// Whether the row is the `FROM` view by now, not the row of its model.
    viewed: bool,
}

impl Gen<'_> {
    /// The `FROM` model.
    fn d(&self) -> &Described {
        self.models[0].0
    }

    /// The model whose rows are read (a view's is the one it is of).
    fn model(&self) -> &TokenStream {
        &self.base
    }

    /// The model, for a constant of it: `<<Stocked as View>::Of>` for a view's.
    fn model_const(&self, c: &Ident) -> TokenStream {
        let model = self.model();
        if self.d().row.is_some() { quote!(<#model>::#c) } else { quote!(#model::#c) }
    }

    /// Whether field `f` is a view's own, not its model's.
    fn is_own(&self, f: &FieldRef) -> bool {
        self.model_of(f).is_some_and(|m| self.models[m].0.info.is_own(&f.name.text))
    }

    fn span(&self, at: q::Span) -> Span {
        // Past the end: the last token (an error where the query stops).
        self.lexed.spans.get(at.start).or(self.lexed.spans.last()).copied().unwrap_or_else(Span::call_site)
    }

    /// The row's name, in each closure: hygienic, so a value in a query can't mean it.
    fn row(&self) -> Ident {
        Ident::new("row", Span::mixed_site())
    }

    fn fresh(&mut self, at: Span) -> Ident {
        self.fresh += 1;
        Ident::new(&format!("__v{}", self.fresh), Span::mixed_site().located_at(at))
    }

    fn hole(index: usize, at: Span) -> Ident {
        Ident::new(&format!("__h{index}"), Span::mixed_site().located_at(at))
    }

    /// Which model of the query a field is of: `Order.id`'s, or the `FROM` model's.
    fn model_of(&self, f: &FieldRef) -> Option<usize> {
        match &f.model {
            None => Some(0),
            Some(m) => self.models.iter().position(|(d, _)| d.info.name == m.text),
        }
    }

    /// A field's model, its ident (spanned where the query names it), and whether it is an
    /// `Option`.
    fn field(&self, f: &FieldRef) -> Option<(usize, Ident, bool)> {
        let m = self.model_of(f)?;
        let d = self.models[m].0;
        let i = d.info.fields.iter().position(|x| x.name == f.name.text)?;
        let mut id = d.fields[i].0.clone();
        id.set_span(self.span(f.name.at));
        Some((m, id, d.info.fields[i].optional))
    }

    /// Field `id` of model `m`, read from the row.
    fn at_row(&self, m: usize, id: &Ident) -> TokenStream {
        let row = self.row();
        if self.tuple {
            let n = syn::Index::from(m);
            return quote!(#row.#n.#id);
        }
        match &self.d().row {
            // Its model's, by the row in it: a `Deref` lends a field, but can't give it away.
            Some(inner) if self.viewed && !self.d().info.is_own(&crate::plain(id)) => quote!(#row.#inner.#id),
            _ => quote!(#row.#id),
        }
    }

    /// The row's type: the `FROM` model (or view), or a tuple of the models joined.
    fn row_type(&self) -> TokenStream {
        let paths = self.models.iter().map(|(_, p)| p);
        match self.models.len() {
            1 if self.viewed => self.models[0].1.clone(),
            1 => self.model().clone(),
            _ => quote!((#(#paths),*)),
        }
    }

    /// Fields read from each model's rows (`model`, then each ident): so rustc reports a
    /// field a model doesn't have at it, and rust-analyzer completes fields.
    fn reads(&self, each: Vec<(usize, Ident)>) -> TokenStream {
        let row = self.row();
        let closures = (0..self.models.len()).map(|m| {
            let path = &self.models[m].1;
            let ids = each.iter().filter(|(n, _)| *n == m).map(|(_, id)| id);
            quote!(let _ = |#row: &#path| { #(let _ = &#row.#ids;)* };)
        });
        quote!(#(#closures)*)
    }

    /// Each field the query names that its model doesn't have, read from the row, so rustc
    /// says so at the field (with a field of a similar name, if there is one).
    fn unknown_fields(&self, parsed: &q::Query) -> Option<TokenStream> {
        let mut named: Vec<&FieldRef> = Vec::new();
        match &parsed.projection {
            Projection::Fields(fs) => named.extend(fs),
            Projection::Aggregates(items) => named.extend(items.iter().map(|i| &i.field).filter(|f| f.name.text != "*")),
            Projection::All => {}
        }
        if let Some((_, g)) = &parsed.group {
            named.extend(g);
        }
        if let Some((_, e)) = &parsed.filter {
            named.extend(e.fields());
        }
        named.extend(parsed.order.iter().map(|o| &o.field).filter(|f| f.name.text != "*"));
        named.extend(parsed.joins.iter().filter_map(|j| j.on.as_ref()).flat_map(|(l, r)| [l, r]));
        let index = parsed.use_index.as_ref().map(|n| n.text.as_str());
        let unknown: Vec<(usize, Ident)> = named
            .into_iter()
            .filter(|f| self.field(f).is_none() && !(f.model.is_none() && Some(f.name.text.as_str()) == index))
            .filter_map(|f| Some((self.model_of(f)?, Ident::new(&f.name.text, self.span(f.name.at)))))
            .collect();
        if unknown.is_empty() {
            return None;
        }
        // A view's row is a field of the view, but not one a query can name.
        if let Some(row) = &self.d().row
            && let Some((_, id)) = unknown.iter().find(|(_, id)| id == row)
        {
            return Some(error(id.span(), &format!("`{id}` is the whole of {}'s row: name its fields as {}'s own (`SELECT id, ..`), or leave out the `SELECT`", self.d().info.view.as_ref().map_or("", |v| v.of.as_str()), self.d().ident)));
        }
        let reads = self.reads(unknown);
        let db = &self.db;
        Some(quote!({ #reads #db::__query::failed() }))
    }

    /// A query that didn't parse or plan: the error, at its token, and each field it names
    /// read from the row.
    fn failed(&self, e: &q::QueryError) -> TokenStream {
        let message = error(self.span(e.at), &e.message);
        let words: BTreeSet<String> = self.lexed.toks.iter().filter_map(|t| if let TokKind::Word(w) = &t.kind { Some(w.clone()) } else { None }).collect();
        let mut each: Vec<(usize, Ident)> = Vec::new();
        for (m, (d, _)) in self.models.iter().enumerate() {
            each.extend(d.fields.iter().filter(|(f, _)| words.contains(&crate::plain(f))).map(|(f, _)| (m, f.clone())));
        }
        // The word being typed, if it is the last and no keyword: it may be part of a field's
        // name (of the model before the `.`, if there is one).
        if let Some(Tok { kind: TokKind::Word(w), at }) = self.lexed.toks.last()
            && !w.chars().all(|c| c.is_ascii_uppercase())
            && !self.models.iter().any(|(d, _)| d.info.name == *w || d.info.fields.iter().any(|f| f.name == *w))
        {
            let n = self.lexed.toks.len();
            let m = match (n.checked_sub(3).map(|i| &self.lexed.toks[i].kind), n.checked_sub(2).map(|i| &self.lexed.toks[i].kind)) {
                (Some(TokKind::Word(model)), Some(TokKind::Punct("."))) => self.models.iter().position(|(d, _)| d.info.name == *model).unwrap_or(0),
                _ => 0,
            };
            each.push((m, Ident::new(w, self.span(*at))));
        }
        let reads = self.reads(each);
        let db = &self.db;
        quote!({ #message; #reads #db::__query::failed() })
    }

/// A value as written: a literal, or the hole's value (a reference to it).
    fn value(&self, v: &Value) -> TokenStream {
        match v {
            Value::Literal(lit, at) => {
                let at = self.span(*at);
                match lit {
                    Literal::Number(n) => n.parse::<TokenStream>().map(|t| respan(t, at)).unwrap_or_else(|_| error(at, "this isn't a number")),
                    Literal::Str(s) => syn::LitStr::new(s, at).into_token_stream(),
                    Literal::Bool(b) => quote_spanned!(at=> #b),
                }
            }
            Value::Hole { index, at, .. } => Self::hole(*index, self.span(*at)).into_token_stream(),
        }
    }

    /// A value made into field `f`'s type (the `Option`'s inside, for an `Option`).
    fn field_value(&mut self, f: &FieldRef, v: &Value) -> TokenStream {
        let Some((m, id, optional)) = self.field(f) else { return error(self.span(f.name.at), "this isn't a field") };
        let val = self.value(v);
        let at = self.span(v.at());
        let name = self.fresh(at);
        let (db, row, model) = (&self.db, self.row(), &self.models[m].1);
        let w = if optional { quote!(opt_field) } else { quote!(field) };
        self.lets.push(quote_spanned!(at=> let #name = #db::__query::#w(|#row: &#model| &#row.#id, #val);));
        name.into_token_stream()
    }

    /// The values of `IN {list}`, made into field `f`'s type.
    fn field_values(&mut self, f: &FieldRef, hole: &Value) -> TokenStream {
        let Some((m, id, optional)) = self.field(f) else { return error(self.span(f.name.at), "this isn't a field") };
        let list = self.value(hole);
        let at = self.span(hole.at());
        let name = self.fresh(at);
        let (db, row, model) = (&self.db, self.row(), &self.models[m].1);
        let w = if optional { quote!(opt_fields) } else { quote!(fields) };
        self.lets.push(quote_spanned!(at=> let #name = #db::__query::#w(|#row: &#model| &#row.#id, #list.iter());));
        name.into_token_stream()
    }

    /// The filter's test of a row.
    fn expr(&mut self, e: &Expr) -> TokenStream {
        match e {
            Expr::Or(a, b) => {
                let (a, b) = (self.expr(a), self.expr(b));
                quote!((#a || #b))
            }
            Expr::And(a, b) => {
                let (a, b) = (self.expr(a), self.expr(b));
                quote!((#a && #b))
            }
            Expr::Not(a, _) => {
                let a = self.expr(a);
                quote!((!#a))
            }
            Expr::Cmp { field, op, value } => {
                let Some((m, id, optional)) = self.field(field) else { return self.index_as_field(field) };
                let f = self.at_row(m, &id);
                let v = self.field_value(field, value);
                let op = match op {
                    CmpOp::Eq => quote!(==),
                    CmpOp::Ne => quote!(!=),
                    CmpOp::Lt => quote!(<),
                    CmpOp::Le => quote!(<=),
                    CmpOp::Gt => quote!(>),
                    CmpOp::Ge => quote!(>=),
                };
                if optional { quote!((#f.as_ref() #op ::core::option::Option::Some(&#v))) } else { quote!((#f #op #v)) }
            }
            Expr::Between { field, low, high } => {
                let Some((m, id, optional)) = self.field(field) else { return self.index_as_field(field) };
                let f = self.at_row(m, &id);
                let (low, high) = (self.field_value(field, low), self.field_value(field, high));
                if optional {
                    quote!((::core::option::Option::Some(&#low) <= #f.as_ref() && #f.as_ref() <= ::core::option::Option::Some(&#high)))
                } else {
                    quote!((#low <= #f && #f <= #high))
                }
            }
            Expr::In { field, values } => {
                let Some((m, id, optional)) = self.field(field) else { return self.index_as_field(field) };
                let f = self.at_row(m, &id);
                let vs: Vec<TokenStream> = values.iter().map(|v| self.field_value(field, v)).collect();
                if optional {
                    quote!((false #(|| #f.as_ref() == ::core::option::Option::Some(&#vs))*))
                } else {
                    quote!((false #(|| #f == #vs)*))
                }
            }
            Expr::InHole { field, hole } => {
                let Some((m, id, optional)) = self.field(field) else { return self.index_as_field(field) };
                let f = self.at_row(m, &id);
                let vs = self.field_values(field, hole);
                if optional { quote!(#f.as_ref().is_some_and(|v| #vs.contains(v))) } else { quote!(#vs.contains(&#f)) }
            }
            Expr::Like { field, prefix, .. } => {
                let Some((m, id, optional)) = self.field(field) else { return self.index_as_field(field) };
                let f = self.at_row(m, &id);
                let db = &self.db;
                if optional {
                    quote!(#f.as_ref().is_some_and(|v| #db::__query::like(v, #prefix)))
                } else {
                    quote!(#db::__query::like(&#f, #prefix))
                }
            }
            Expr::IsNull { field, not } => {
                let Some((m, id, optional)) = self.field(field) else { return self.index_as_field(field) };
                let f = self.at_row(m, &id);
                if !optional {
                    return error(self.span(field.name.at), &format!("`{}` isn't an `Option`, so it is never NULL", field.name.text));
                }
                if *not { quote!(#f.is_some()) } else { quote!(#f.is_none()) }
            }
            Expr::Field(field) => {
                let Some((m, id, optional)) = self.field(field) else { return self.index_as_field(field) };
                let f = self.at_row(m, &id);
                if optional { quote!((#f == ::core::option::Option::Some(true))) } else { quote!((#f)) }
            }
        }
    }

    /// A `USE INDEX`'s name left in the filter: an index made by a function can't be tested on
    /// a row.
    fn index_as_field(&self, f: &FieldRef) -> TokenStream {
        error(self.span(f.name.at), &format!("`{}` is an index made by a function: only a range of it can be read, so test the field it is made from", f.name.text))
    }

    /// How many parts a key has, and whether its type is a tuple of them.
    fn parts(&self, key: &KeyRef) -> (usize, bool) {
        match key {
            KeyRef::PrimaryKey => {
                let n = self.d().info.primary_key.len();
                (n, n > 1)
            }
            KeyRef::Index(name) => {
                let n = self.d().info.indexes.iter().find(|i| i.name == *name).map_or(1, |i| match &i.on {
                    IndexOn::Fields(fs) => fs.len(),
                    IndexOn::Function => 1,
                });
                (n, self.d().index_keys.iter().any(|i| i.name == *name && i.tuple))
            }
        }
    }

    /// The index's constant: `Order::__haplak_index_customer`.
    fn index_const(&self, name: &str) -> TokenStream {
        self.model_const(&crate::described::query_const(name))
    }

    /// Part `part` of key `key`, made from `val`.
    fn key_value(&mut self, key: &KeyRef, part: usize, val: TokenStream, at: Span) -> TokenStream {
        let (db, model) = (&self.db, self.model());
        let made = match key {
            KeyRef::PrimaryKey if self.parts(key).1 => quote_spanned!(at=> #db::__query::pk_part::<#part, #model, _>(#val)),
            KeyRef::PrimaryKey => quote_spanned!(at=> #db::__query::pk::<#model, _>(#val)),
            KeyRef::Index(name) => {
                let c = self.index_const(name);
                match self.parts(key) {
                    (_, true) => quote_spanned!(at=> #db::__query::key_part::<#part, _, _, _>(#c, #val)),
                    _ => quote_spanned!(at=> #db::__query::key(#c, #val)),
                }
            }
        };
        let name = self.fresh(at);
        self.lets.push(quote_spanned!(at=> let #name = #made;));
        name.into_token_stream()
    }

    /// The values of `IN {list}`, as part `part` of key `key`.
    fn key_values(&mut self, key: &KeyRef, part: usize, list: TokenStream, at: Span) -> TokenStream {
        let (db, model) = (&self.db, self.model());
        match key {
            KeyRef::PrimaryKey if self.parts(key).1 => quote_spanned!(at=> #db::__query::pk_parts::<#part, #model, _>(#list.iter())),
            KeyRef::PrimaryKey => quote_spanned!(at=> #db::__query::pks::<#model, _>(#list.iter())),
            KeyRef::Index(name) => {
                let c = self.index_const(name);
                match self.parts(key) {
                    (_, true) => quote_spanned!(at=> #db::__query::key_parts::<#part, _, _, _>(#c, #list.iter())),
                    _ => quote_spanned!(at=> #db::__query::keys(#c, #list.iter())),
                }
            }
        }
    }

    fn value_key(&mut self, key: &KeyRef, part: usize, v: &Value) -> TokenStream {
        let val = self.value(v);
        let at = self.span(v.at());
        self.key_value(key, part, val, at)
    }

    /// The bounds of the next part of a key, as keys (for `Source::index`) or as values.
    fn bounds(&mut self, key: &KeyRef, part: usize, range: &q::KeyRange, as_keys: bool) -> TokenStream {
        let db = self.db.clone();
        let wrap = |v: TokenStream| if as_keys { quote!(#db::__query::bytes(&#v)) } else { v };
        let bound = |g: &mut Self, b: &Option<(Value, bool)>| match b {
            Some((v, incl)) => {
                let k = wrap(g.value_key(key, part, v));
                if *incl { quote!(::core::ops::Bound::Included(#k)) } else { quote!(::core::ops::Bound::Excluded(#k)) }
            }
            None => quote!(::core::ops::Bound::Unbounded),
        };
        let (from, to) = match &range.prefix {
            Some(prefix) => {
                let at = Span::call_site();
                let from = wrap(self.key_value(key, part, quote!(#prefix), at));
                let to = match q::prefix_end(prefix) {
                    Some(end) => {
                        let k = wrap(self.key_value(key, part, quote!(#end), at));
                        quote!(::core::ops::Bound::Excluded(#k))
                    }
                    None => quote!(::core::ops::Bound::Unbounded),
                };
                (quote!(::core::ops::Bound::Included(#from)), to)
            }
            None => (bound(self, &range.from), bound(self, &range.to)),
        };
        quote!((#from, #to))
    }

    /// The bytes of the fixed first parts of an index's key.
    fn prefix(&mut self, key: &KeyRef, eq: &[Value]) -> TokenStream {
        let db = self.db.clone();
        let parts: Vec<TokenStream> = eq.iter().enumerate().map(|(i, v)| self.value_key(key, i, v)).collect();
        quote!({ let mut p = ::std::vec::Vec::new(); #(#db::__query::push(&#parts, &mut p);)* p })
    }

    /// Where the plan reads: a `Vec<Source>`.
    fn sources(&mut self, access: &Access) -> TokenStream {
        let (db, model) = (self.db.clone(), self.model().clone());
        let all_keys = quote!(#db::__query::Source::keys::<#model>((::core::ops::Bound::Unbounded, ::core::ops::Bound::Unbounded)));
        match access {
            Access::Full | Access::InOrder { key: KeyRef::PrimaryKey, .. } => quote!(::std::vec![#all_keys]),
            Access::InOrder { key: KeyRef::Index(name), .. } => quote!(::std::vec![#db::__query::Source::index(#name, ::std::vec::Vec::new(), ::core::option::Option::None, false, false)]),
            Access::Range { key: KeyRef::PrimaryKey, range } if self.d().info.primary_key.len() == 1 => match range.eq.first() {
                Some(v) => {
                    let k = self.value_key(&KeyRef::PrimaryKey, 0, v);
                    quote!(::std::vec![#db::__query::Source::get::<#model>(&#k)])
                }
                None => {
                    let bounds = self.bounds(&KeyRef::PrimaryKey, 0, range, false);
                    quote!(::std::vec![#db::__query::Source::keys::<#model>(#bounds)])
                }
            },
            Access::Range { key, range } => {
                let (n, _) = self.parts(key);
                let prefix = self.prefix(key, &range.eq);
                let whole = range.eq.len() == n;
                let next = if range.from.is_some() || range.to.is_some() || range.prefix.is_some() {
                    let b = self.bounds(key, range.eq.len(), range, true);
                    quote!(::core::option::Option::Some(#b))
                } else {
                    quote!(::core::option::Option::None)
                };
                let last = range.eq.len() + 1 == n;
                match key {
                    KeyRef::PrimaryKey => quote!(::std::vec![#db::__query::Source::primary(#prefix, #next, #whole, #last)]),
                    KeyRef::Index(name) => quote!(::std::vec![#db::__query::Source::index(#name, #prefix, #next, #whole, #last)]),
                }
            }
            Access::Lookups { key, eq, values } => {
                let part = eq.len();
                let prefix = self.prefix(key, eq);
                let whole = part + 1 == self.parts(key).0;
                let several = self.parts(key).0 > 1;
                let one = |k: TokenStream| match key {
                    KeyRef::PrimaryKey if several => quote!({ let mut p = prefix.clone(); #db::__query::push(&#k, &mut p); out.push((p.clone(), #db::__query::Source::primary(p, ::core::option::Option::None, #whole, false))); }),
                    KeyRef::PrimaryKey => quote!({ let mut p = ::std::vec::Vec::new(); #db::__query::push(&#k, &mut p); out.push((p, #db::__query::Source::get::<#model>(&#k))); }),
                    KeyRef::Index(name) => quote!({ let mut p = prefix.clone(); #db::__query::push(&#k, &mut p); out.push((p.clone(), #db::__query::Source::index(#name, p, ::core::option::Option::None, #whole, false))); }),
                };
                let mut each = Vec::new();
                for v in values {
                    match v {
                        Value::Hole { index, at, .. } if self.lists.contains(index) => {
                            let at = self.span(*at);
                            let list = self.key_values(key, part, Self::hole(*index, at).into_token_stream(), at);
                            let push = one(quote!(k));
                            each.push(quote!(for k in #list { #push }));
                        }
                        _ => {
                            let k = self.value_key(key, part, v);
                            each.push(one(k));
                        }
                    }
                }
                quote!({ let prefix: ::std::vec::Vec<u8> = #prefix; let _ = &prefix; let mut out = ::std::vec::Vec::new(); #(#each)* #db::__query::distinct(out) })
            }
        }
    }

}

/// The holes that are lists (`IN {list}`).
fn list_holes(parsed: &q::Query) -> BTreeSet<usize> {
        fn walk(e: &Expr, out: &mut BTreeSet<usize>) {
            match e {
                Expr::Or(a, b) | Expr::And(a, b) => {
                    walk(a, out);
                    walk(b, out);
                }
                Expr::Not(a, _) => walk(a, out),
                Expr::InHole { hole: Value::Hole { index, .. }, .. } => {
                    out.insert(*index);
                }
                _ => {}
            }
        }
        let mut out = BTreeSet::new();
        if let Some((_, e)) = &parsed.filter {
            walk(e, &mut out);
        }
        out
}

impl Gen<'_> {
    /// The expansion of a query that planned.
    fn query(&mut self, parsed: &q::Query, plan: &Plan) -> TokenStream {
        let (db, model, row) = (self.db.clone(), self.model().clone(), self.row());
        // Each hole, evaluated once, before anything else: a reference to its value (a
        // `LIMIT`'s is a `usize`).
        let limit_hole = match &parsed.limit {
            Some((_, Count::Hole { index, .. })) => Some(*index),
            _ => None,
        };
        let holes: Vec<TokenStream> = self
            .lexed
            .holes
            .iter()
            .enumerate()
            .map(|(i, (expr, at))| {
                let h = Self::hole(i, *at);
                if Some(i) == limit_hole { quote_spanned!(*at=> let #h: usize = #expr;) } else { quote_spanned!(*at=> let #h = &(#expr);) }
            })
            .collect();
        let warning = plan.warning.as_ref().map(|w| {
            let (message, at) = (&w.message, self.span(w.at));
            let def = Ident::new("this_query_reads_every_row", Span::mixed_site());
            let call = Ident::new("this_query_reads_every_row", Span::mixed_site().located_at(at));
            quote!(#[deprecated(note = #message)] fn #def() {} #call();)
        });
        let explain = q::explain(plan);
        let made = match &plan.aggregate {
            Some(Aggregate::Groups { index, items }) => Some(self.groups(parsed, plan, index, items, &explain)),
            Some(Aggregate::Sum { sum }) => Some(self.sum_value(plan, sum, &explain)),
            Some(Aggregate::End { max }) => Some(self.end_value(plan, *max, &explain)),
            Some(Aggregate::Count) | None => None,
        };
        if let Some(made) = made {
            let lets = &self.lets;
            return quote!({
                #(#holes)*
                #warning
                #(#lets)*
                #made
            });
        }
        let sources = self.sources(&plan.access);
        let desc = plan.order == OrderPlan::Reversed;
        let mut chain = Vec::new();
        // The `WHERE`'s terms on the `FROM` model filter the rows read, before they are joined;
        // the others, the joined rows.
        let (own, others): (Vec<&Expr>, Vec<&Expr>) = match &plan.filter {
            Some(e) => e.and_terms().into_iter().partition(|t| t.fields().iter().all(|f| self.model_of(f) == Some(0) && !self.is_own(f))),
            None => (Vec::new(), Vec::new()),
        };
        if let Some(test) = self.all(&own) {
            chain.push(quote!(.__where(move |#row: &#model| #test)));
        }
        // A view's rows are made once its model's have been filtered, so no total is read for a
        // row left out (nor any, for a count that asks for none of the view's own fields).
        if self.d().row.is_some() && (plan.aggregate != Some(Aggregate::Count) || !others.is_empty()) {
            let view = &self.models[0].1;
            chain.push(quote!(.__view::<#view>()));
            self.viewed = true;
        }
        self.tuple = self.models.len() > 1;
        let row_type = self.row_type();
        if self.tuple {
            chain.push(self.join(&plan.joins, &row_type));
        }
        if let Some(test) = self.all(&others) {
            chain.push(quote!(.filter(move |#row: &#row_type| #test)));
        }
        if let OrderPlan::Sorted(items) = &plan.order {
            let (a, b) = (Ident::new("a", Span::mixed_site()), Ident::new("b", Span::mixed_site()));
            let mut cmp = quote!(::core::cmp::Ordering::Equal);
            for item in items {
                let Some((m, id, _)) = self.field(&item.field) else { return self.index_as_field(&item.field) };
                let n = syn::Index::from(m);
                let (x, y) = if self.tuple { (quote!(#a.#n.#id), quote!(#b.#n.#id)) } else { (quote!(#a.#id), quote!(#b.#id)) };
                let one = if item.desc { quote!(#db::__query::order(&#y, &#x)) } else { quote!(#db::__query::order(&#x, &#y)) };
                cmp = quote!(#cmp.then_with(|| #one));
            }
            chain.push(quote!(.__sort(move |#a: &#row_type, #b: &#row_type| #cmp)));
        }
        match &plan.limit {
            Some(Count::Number(n, _)) => {
                let n = *n as usize;
                chain.push(quote!(.limit(#n)));
            }
            Some(Count::Hole { index, at, .. }) => {
                let h = Self::hole(*index, self.span(*at));
                chain.push(quote!(.limit(#h)));
            }
            None => {}
        }
        if let Some(count) = self.count(plan) {
            chain.push(count);
        }
        match &parsed.projection {
            Projection::Fields(fs) => {
                let read: Vec<(Ident, TokenStream)> = fs.iter().filter_map(|f| self.field(f).map(|(m, id, _)| (id.clone(), self.at_row(m, &id)))).collect();
                let made = match (&parsed.into, read.as_slice()) {
                    (Some(into), _) => {
                        let into = self.path(into);
                        let (names, values): (Vec<&Ident>, Vec<&TokenStream>) = read.iter().map(|(n, v)| (n, v)).unzip();
                        quote!(#into { #(#names: #values),* })
                    }
                    (None, [(_, one)]) => one.clone(),
                    (None, _) => {
                        let values = read.iter().map(|(_, v)| v);
                        quote!((#(#values),*))
                    }
                };
                // Paged from the projected row, if it says where the row is.
                match self.position(fs, parsed.into.is_some(), plan, &row_type) {
                    Ok(position) => chain.push(quote!(.__project_paged(move |#row: #row_type| #made, #position))),
                    Err(missing) => {
                        let marker = Ident::new(&format!("SELECT_ALSO_{}", missing.join("_AND_").replace('.', "_")), Span::call_site());
                        self.lets.push(quote!(#[allow(non_camel_case_types)] struct #marker;));
                        chain.push(quote!(.__project::<_, #marker>(move |#row: #row_type| #made)));
                    }
                }
            }
            Projection::All | Projection::Aggregates(_) => {}
        }
        let lets = &self.lets;
        let query = quote!(#db::Query::<#model>::__new(#explain, #sources, #desc) #(#chain)*);
        // `COUNT(*)`: the rows the query finds, counted as `select_count` counts them.
        let made = if plan.aggregate == Some(Aggregate::Count) {
            let tx = Ident::new("tx", Span::mixed_site());
            quote!({
                let counted = #query;
                #db::ValueQuery::<#model, usize>::__new(#explain, move |#tx: &mut #db::Tx<'_>| #tx.select_count(&counted))
            })
        } else {
            query
        };
        quote!({
            #(#holes)*
            #warning
            #(#lets)*
            #made
        })
    }

    /// The sum's constant: `Order::__haplak_sum_total_pence_by_customer`.
    fn sum_const(&self, name: &str) -> TokenStream {
        self.model_const(&crate::described::query_sum_const(name))
    }

    /// The ranges of an index's keys a plan reads, in key order: a `Vec<KeyRange>`.
    fn key_ranges(&mut self, access: &Access) -> TokenStream {
        let db = self.db.clone();
        match access {
            Access::Range { key: key @ KeyRef::Index(_), range } => {
                let (n, _) = self.parts(key);
                let prefix = self.prefix(key, &range.eq);
                let whole = range.eq.len() == n;
                let next = if range.from.is_some() || range.to.is_some() || range.prefix.is_some() {
                    let b = self.bounds(key, range.eq.len(), range, true);
                    quote!(::core::option::Option::Some(#b))
                } else {
                    quote!(::core::option::Option::None)
                };
                let last = range.eq.len() + 1 == n;
                quote!(::std::vec![#db::__query::group_range(#prefix, #next, #whole, #last)])
            }
            Access::Lookups { key: key @ KeyRef::Index(_), eq, values } => {
                let part = eq.len();
                let prefix = self.prefix(key, eq);
                let whole = part + 1 == self.parts(key).0;
                let one = |k: TokenStream| quote!({ let mut p = prefix.clone(); #db::__query::push(&#k, &mut p); out.push(#db::__query::group_range(p, ::core::option::Option::None, #whole, false)); });
                let mut each = Vec::new();
                for v in values {
                    match v {
                        Value::Hole { index, at, .. } if self.lists.contains(index) => {
                            let at = self.span(*at);
                            let list = self.key_values(key, part, Self::hole(*index, at).into_token_stream(), at);
                            let push = one(quote!(k));
                            each.push(quote!(for k in #list { #push }));
                        }
                        _ => {
                            let k = self.value_key(key, part, v);
                            each.push(one(k));
                        }
                    }
                }
                quote!({ let prefix: ::std::vec::Vec<u8> = #prefix; let _ = &prefix; let mut out = ::std::vec::Vec::new(); #(#each)* #db::__query::ranges(out) })
            }
            _ => error(Span::call_site(), "an aggregate reads an index"),
        }
    }

    /// A grouped query: a `GroupQuery`, whose groups (`R`) are `(key, count, totals..)`.
    fn groups(&mut self, parsed: &q::Query, plan: &Plan, index: &str, items: &[GroupItem], explain: &str) -> TokenStream {
        let (db, model) = (self.db.clone(), self.model().clone());
        let key = KeyRef::Index(index.to_string());
        let (n_parts, tuple) = self.parts(&key);
        let ranges = self.key_ranges(&plan.access);
        // Every sum read: the `SELECT`'s, then the `ORDER BY`'s.
        let mut sums: Vec<String> = items.iter().filter_map(|i| if let GroupItem::Sum(s) = i { Some(s.clone()) } else { None }).collect();
        let sum_of = |f: &FieldRef| self.d().info.sums.iter().find(|s| s.field.as_deref() == Some(f.name.text.as_str()) && s.by.as_deref() == Some(index)).map(|s| s.name.clone());
        for o in parsed.order.iter().filter(|o| o.agg == Some(Agg::Sum)) {
            if let Some(s) = sum_of(&o.field)
                && !sums.contains(&s)
            {
                sums.push(s);
            }
        }
        let names: Vec<String> = parsed.group.as_ref().map(|(_, g)| g.iter().map(|f| f.name.text.clone()).collect()).unwrap_or_default();
        let (k, n, t) = (Ident::new("k", Span::mixed_site()), Ident::new("n", Span::mixed_site()), Ident::new("t", Span::mixed_site()));
        let index_const = self.index_const(index);
        let totals = sums.iter().enumerate().map(|(j, s)| {
            let c = self.sum_const(s);
            quote!(#db::__query::group_total(#c, #t[#j])?)
        });
        let decode = quote!(move |#k: &#db::Key, #n: usize, #t: &[#db::Amount]| ::core::result::Result::<_, #db::Error>::Ok((#db::__query::group_key(#index_const, #k)?, #n, #(#totals,)*)));
        // Where an item is in a group: `r.0` (or `r.0.1`, a part of the key), `r.1` (its count),
        // `r.2`.. (its totals).
        let in_group = |r: &Ident, item: &GroupItem| -> TokenStream {
            match item {
                GroupItem::Part(i) if tuple => {
                    let i = syn::Index::from(*i);
                    quote!(#r.0.#i)
                }
                GroupItem::Part(_) => quote!(#r.0),
                GroupItem::Count => quote!(#r.1),
                GroupItem::Sum(s) => {
                    let j = syn::Index::from(2 + sums.iter().position(|x| x == s).unwrap_or(0));
                    quote!(#r.#j)
                }
            }
        };
        // An `ORDER BY` item as a group item.
        let order_item = |o: &q::OrderItem| -> GroupItem {
            match o.agg {
                Some(Agg::Count) => GroupItem::Count,
                Some(_) => GroupItem::Sum(sum_of(&o.field).unwrap_or_default()),
                None => GroupItem::Part(names.iter().position(|x| *x == o.field.name.text).unwrap_or(0)),
            }
        };
        let mut chain = Vec::new();
        if let OrderPlan::Sorted(order) = &plan.order {
            let (a, b) = (Ident::new("a", Span::mixed_site()), Ident::new("b", Span::mixed_site()));
            let mut cmp = quote!(::core::cmp::Ordering::Equal);
            for o in order {
                let item = order_item(o);
                let (x, y) = (in_group(&a, &item), in_group(&b, &item));
                let one = if o.desc { quote!(#db::__query::order(&#y, &#x)) } else { quote!(#db::__query::order(&#x, &#y)) };
                cmp = quote!(#cmp.then_with(|| #one));
            }
            chain.push(quote!(.__sort(move |#a, #b| #cmp)));
        }
        match &plan.limit {
            Some(Count::Number(n, _)) => {
                let n = *n as usize;
                chain.push(quote!(.limit(#n)));
            }
            Some(Count::Hole { index, at, .. }) => {
                let h = Self::hole(*index, self.span(*at));
                chain.push(quote!(.limit(#h)));
            }
            None => {}
        }
        // What each group is made into: its items, in the `SELECT`'s order.
        let r = Ident::new("r", Span::mixed_site());
        let values: Vec<TokenStream> = items.iter().map(|i| {
            let v = in_group(&r, i);
            if matches!(i, GroupItem::Part(_)) { quote!(::core::clone::Clone::clone(&#v)) } else { v }
        }).collect();
        let made = if let [one] = values.as_slice() { one.clone() } else { quote!((#(#values),*)) };
        // Where a group is, from what it is made into: every part of the key, and what the
        // `ORDER BY` names, if sorted.
        let out = Ident::new("out", Span::mixed_site());
        let at_out = |item: &GroupItem| -> Option<TokenStream> {
            let j = items.iter().position(|i| i == item)?;
            Some(if items.len() == 1 {
                quote!((*#out))
            } else {
                let j = syn::Index::from(j);
                quote!(#out.#j)
            })
        };
        let mut missing: Vec<String> = (0..n_parts).filter(|i| at_out(&GroupItem::Part(*i)).is_none()).map(|i| names.get(i).cloned().unwrap_or_default()).collect();
        let sorted: Vec<(&q::OrderItem, GroupItem)> = match &plan.order {
            OrderPlan::Sorted(order) => order.iter().map(|o| (o, order_item(o))).collect(),
            _ => Vec::new(),
        };
        for (o, item) in &sorted {
            if at_out(item).is_none() {
                missing.push(match o.agg {
                    Some(a) if o.field.name.text == "*" => a.text().to_string(),
                    Some(a) => format!("{}_{}", a.text(), o.field.name.text),
                    None => o.field.name.text.clone(),
                });
            }
        }
        if missing.is_empty() {
            let parts: Vec<TokenStream> = (0..n_parts).filter_map(|i| at_out(&GroupItem::Part(i))).collect();
            let key = if tuple { quote!(#db::__query::bytes(&(#(::core::clone::Clone::clone(&#parts)),*))) } else { quote!(#db::__query::bytes(&#(#parts)*)) };
            if sorted.is_empty() {
                chain.push(quote!(.__project_paged(move |#r| #made, move |#out| #key)));
            } else {
                // A group, against what the last one was made into.
                let mut cmp = quote!(::core::cmp::Ordering::Equal);
                for (o, item) in &sorted {
                    let v = at_out(item);
                    let f = in_group(&r, item);
                    let one = if o.desc { quote!(#db::__query::order(&#v, &#f)) } else { quote!(#db::__query::order(&#f, &#v)) };
                    cmp = quote!(#cmp.then_with(|| #one));
                }
                chain.push(quote!(.__project_sorted(move |#r| #made, move |#out| #key, move |#r, #out| #cmp)));
            }
        } else {
            let mut seen = Vec::new();
            missing.retain(|m| if seen.contains(m) { false } else { seen.push(m.clone()); true });
            let marker = Ident::new(&format!("SELECT_ALSO_{}", missing.join("_AND_")), Span::call_site());
            self.lets.push(quote!(#[allow(non_camel_case_types)] struct #marker;));
            chain.push(quote!(.__project::<_, #marker>(move |#r| #made)));
        }
        let sum_names = sums.iter();
        quote!(#db::GroupQuery::<#model, _>::__new(#explain, #index, #ranges, ::std::vec![#(#sum_names),*], #decode) #(#chain)*)
    }

    /// One `SUM`: the total over the model, one group's, or a range of groups' added up.
    fn sum_value(&mut self, plan: &Plan, sum: &str, explain: &str) -> TokenStream {
        let (db, model) = (self.db.clone(), self.model().clone());
        let tx = Ident::new("tx", Span::mixed_site());
        let c = self.sum_const(sum);
        let read = match &plan.access {
            Access::Full => quote!(#tx.sum(#c)),
            Access::Range { key: key @ KeyRef::Index(_), range } if range.eq.len() == self.parts(key).0 => {
                let parts: Vec<TokenStream> = range.eq.iter().enumerate().map(|(i, v)| self.value_key(key, i, v)).collect();
                let k = if self.parts(key).1 { quote!((#(#parts,)*)) } else { quote!(#(#parts)*) };
                let name = self.fresh(Span::call_site());
                self.lets.push(quote!(let #name = #k;));
                quote!(#tx.sum_by(#c, &#name))
            }
            access => {
                let ranges = self.key_ranges(access);
                let name = self.fresh(Span::call_site());
                self.lets.push(quote!(let #name = #ranges;));
                quote!(#db::__query::sum_over(#tx, #c, ::core::clone::Clone::clone(&#name)))
            }
        };
        quote!(#db::ValueQuery::<#model, _>::__new(#explain, move |#tx: &mut #db::Tx<'_>| #read))
    }

    /// One `MIN` or `MAX`: the first or last key of an index (or the primary key) in a range.
    fn end_value(&mut self, plan: &Plan, max: bool, explain: &str) -> TokenStream {
        let (db, model) = (self.db.clone(), self.model().clone());
        let tx = Ident::new("tx", Span::mixed_site());
        let read = match &plan.access {
            Access::Range { key: KeyRef::PrimaryKey, range } => {
                let bounds = match range.eq.first() {
                    Some(v) => {
                        let k = self.value_key(&KeyRef::PrimaryKey, 0, v);
                        quote!((::core::ops::Bound::Included(::core::clone::Clone::clone(&#k)), ::core::ops::Bound::Included(#k)))
                    }
                    None => self.bounds(&KeyRef::PrimaryKey, 0, range, false),
                };
                let name = self.fresh(Span::call_site());
                self.lets.push(quote!(let #name = #bounds;));
                quote!(#db::__query::key_end::<#model>(#tx, ::core::clone::Clone::clone(&#name), #max))
            }
            Access::Range { key: KeyRef::Index(index), .. } | Access::Lookups { key: KeyRef::Index(index), .. } => {
                let ranges = self.key_ranges(&plan.access);
                let c = self.index_const(index);
                let name = self.fresh(Span::call_site());
                self.lets.push(quote!(let #name = #ranges;));
                quote!(#db::__query::index_end(#tx, #c, ::core::clone::Clone::clone(&#name), #max))
            }
            _ => return error(Span::call_site(), "`MIN` and `MAX` of the primary key take a range of it, not `IN`"),
        };
        quote!(#db::ValueQuery::<#model, _>::__new(#explain, move |#tx: &mut #db::Tx<'_>| #read))
    }

    /// How `.after` finds where a projected row is, from the fields it holds: a closure from
    /// the projected value to a `Position`; or the fields it lacks for that (as written).
    fn position(&self, fs: &[FieldRef], into: bool, plan: &Plan, row_type: &TokenStream) -> Result<TokenStream, Vec<String>> {
        let db = &self.db;
        let out = Ident::new("out", Span::mixed_site());
        // Each field a position needs: each model's primary key, then what orders the rows (the
        // `ORDER BY`, when sorted in memory; else the index read).
        let mut needed: Vec<(usize, String)> = (0..self.models.len()).flat_map(|k| self.models[k].0.info.primary_key.iter().map(move |f| (k, f.clone()))).collect();
        let mut index = None;
        match (&plan.order, &plan.access) {
            (OrderPlan::Sorted(items), _) => {
                for item in items {
                    needed.push((self.model_of(&item.field).unwrap_or(0), item.field.name.text.clone()));
                }
            }
            (_, Access::Range { key: KeyRef::Index(name), .. } | Access::Lookups { key: KeyRef::Index(name), .. } | Access::InOrder { key: KeyRef::Index(name), .. }) => {
                let info = self.d().info.indexes.iter().find(|i| i.name == *name);
                match info.map(|i| &i.on) {
                    Some(IndexOn::Fields(parts)) => {
                        needed.extend(parts.iter().map(|p| (0, p.clone())));
                        index = Some((name.clone(), parts.clone(), info.is_some_and(|i| i.optional)));
                    }
                    // Its keys are made by a function, from no field the row shows.
                    _ => return Err(vec![format!("{name}_IS_MADE_BY_A_FUNCTION")]),
                }
            }
            _ => {}
        }
        // Where each is in the projected value: `out.price_pence` (`INTO`), `out.1`, or `out`.
        let at = |k: usize, name: &str| -> Option<TokenStream> {
            let j = fs.iter().position(|f| self.model_of(f) == Some(k) && f.name.text == name)?;
            let (_, id, _) = self.field(&fs[j])?;
            Some(match (into, fs.len()) {
                (true, _) => quote!(#out.#id),
                (false, 1) => quote!((*#out)),
                (false, _) => {
                    let n = syn::Index::from(j);
                    quote!(#out.#n)
                }
            })
        };
        let written = |k: usize, name: &str| if self.models.len() > 1 { format!("{}.{name}", self.models[k].0.info.name) } else { name.to_string() };
        let mut missing: Vec<String> = Vec::new();
        for (k, name) in &needed {
            let w = written(*k, name);
            if at(*k, name).is_none() && !missing.contains(&w) {
                missing.push(w);
            }
        }
        if !missing.is_empty() {
            return Err(missing);
        }
        let keys = (0..self.models.len()).map(|k| {
            let parts = self.models[k].0.info.primary_key.iter().map(|f| at(k, f));
            quote!({ let mut p = ::std::vec::Vec::new(); #(#db::__query::push(&#parts, &mut p);)* #db::Key(p) })
        });
        let index_keys = match index {
            Some((name, parts, optional)) => {
                // An optional index holds a row only with its `Some`s.
                let mut opts = Vec::new();
                let mut values = Vec::new();
                for (n, p) in parts.iter().enumerate() {
                    let a = at(0, p);
                    let is_opt = optional && self.d().info.fields.iter().any(|f| f.name == *p && f.optional);
                    if is_opt {
                        let v = Ident::new(&format!("part{n}"), Span::mixed_site());
                        opts.push((v.clone(), a));
                        values.push(quote!(#v));
                    } else {
                        values.push(quote!(&#a));
                    }
                }
                let key = if values.len() == 1 { quote!(#db::__query::bytes(#(#values)*)) } else { quote!(#db::__query::bytes(&(#(::core::clone::Clone::clone(#values)),*))) };
                let entry = quote!(::std::vec![#db::__query::entry(#name, #key)]);
                if opts.is_empty() {
                    entry
                } else {
                    let (vars, accesses): (Vec<Ident>, Vec<TokenStream>) = opts.into_iter().map(|(v, a)| (v, a.unwrap_or_default())).unzip();
                    quote!(match (#(#accesses.as_ref(),)*) { (#(::core::option::Option::Some(#vars),)*) => #entry, _ => ::std::vec::Vec::new() })
                }
            }
            None => quote!(::std::vec::Vec::new()),
        };
        let cmp = match &plan.order {
            OrderPlan::Sorted(items) => {
                let r = Ident::new("r", Span::mixed_site());
                let mut lets = Vec::new();
                let mut cmp = quote!(::core::cmp::Ordering::Equal);
                for (n, item) in items.iter().enumerate() {
                    let k = self.model_of(&item.field).unwrap_or(0);
                    let (_, id, _) = self.field(&item.field).ok_or_else(|| vec![item.field.text()])?;
                    let a = at(k, &item.field.name.text);
                    let v = Ident::new(&format!("last{n}"), Span::mixed_site());
                    lets.push(quote!(let #v = ::core::clone::Clone::clone(&#a);));
                    let f = if self.tuple {
                        let i = syn::Index::from(k);
                        quote!(#r.#i.#id)
                    } else {
                        quote!(#r.#id)
                    };
                    let one = if item.desc { quote!(#db::__query::order(&#v, &#f)) } else { quote!(#db::__query::order(&#f, &#v)) };
                    cmp = quote!(#cmp.then_with(|| #one));
                }
                quote!({ #(#lets)* #db::__query::cmp(move |#r: &#row_type| #cmp) })
            }
            _ => quote!(::core::option::Option::None),
        };
        Ok(quote!(move |#out| #db::__query::Position { keys: ::std::vec![#(#keys),*], index_keys: #index_keys, cmp: #cmp }))
    }

    /// The test that every term passes, if there are any.
    fn all(&mut self, terms: &[&Expr]) -> Option<TokenStream> {
        let tests: Vec<TokenStream> = terms.iter().map(|t| self.expr(t)).collect();
        (!tests.is_empty()).then(|| quote!(#(#tests)&&*))
    }

    /// `.__join(..)`: each row read, joined. Each join is a loop over the rows it finds (by
    /// primary key, as `tx.get` reads them, or by an index, as `tx.all_by` does), from a
    /// field of a model before it.
    fn join(&self, joins: &[q::JoinPlan], row_type: &TokenStream) -> TokenStream {
        let (db, model) = (&self.db, self.model());
        let tx = Ident::new("tx", Span::mixed_site());
        let rows: Vec<Ident> = (0..self.models.len()).map(|k| Ident::new(&format!("row{k}"), Span::mixed_site())).collect();
        let last = rows.len() - 1;
        let each = rows.iter().enumerate().map(|(k, r)| {
            let at = self.models[k].1.clone().into_iter().next().map_or_else(Span::call_site, |t| t.span());
            if k == last { quote!(#r) } else { quote_spanned!(at=> ::core::clone::Clone::clone(&#r)) }
        });
        let mut body = quote!(out.push((#(#each),*)););
        for (j, plan) in joins.iter().enumerate().rev() {
            let k = j + 1;
            let (target, path) = (self.models[k].0, &self.models[k].1);
            let Some(s) = self.model_of(&plan.from) else { return error(self.span(plan.from.name.at), "this model isn't in the query") };
            let source = self.models[s].0;
            let Some(from) = source.info.fields.iter().position(|f| f.name == plan.from.name.text) else { return error(self.span(plan.from.name.at), "this isn't a field") };
            let at = self.span(plan.from.name.at);
            let (mut from_id, from_info) = (source.fields[from].0.clone(), &source.info.fields[from]);
            from_id.set_span(at);
            let row_s = &rows[s];
            let value = quote_spanned!(at=> &#row_s.#from_id);
            // A `Ref` or an `Id` to the model: its key is through `Follow`.
            let refers_to = |info: &q::FieldInfo, name: &str| matches!(&info.kind, q::FieldKind::Reference { target } | q::FieldKind::Id { target } if target == name);
            let found = match &plan.by {
                q::JoinBy::Get => {
                    // Or the joined model's key is a `Ref` to this one (a row of its own for
                    // each of this one's), and this is this one's key.
                    let to = target.info.fields.iter().find(|f| f.name == plan.to.name.text);
                    let its_key = to.is_some_and(|t| refers_to(t, &source.info.name)) && source.info.primary_key == [plan.from.name.text.clone()];
                    let source_path = &self.models[s].1;
                    let key = match (refers_to(from_info, &target.info.name), from_info.optional) {
                        (false, false) if its_key => quote_spanned!(at=> #db::__query::own_key::<#source_path, #path>(#value)),
                        (true, false) => quote_spanned!(at=> #db::__query::ref_key::<#path, _>(#value)),
                        (true, true) => quote_spanned!(at=> #db::__query::opt_ref_key::<#path, _>(#value)),
                        (false, false) => quote_spanned!(at=> #db::__query::pk_key::<#path, _>(#value)),
                        (false, true) => quote_spanned!(at=> #db::__query::opt_pk_key::<#path, _>(#value)),
                    };
                    quote!(#db::__query::join_get::<#path>(#tx, #key)?)
                }
                q::JoinBy::AllBy(index) => {
                    let c = crate::described::query_const(index);
                    let to = target.info.fields.iter().find(|f| f.name == plan.to.name.text);
                    let by_pk = source.info.primary_key == [plan.from.name.text.clone()];
                    let source_path = &self.models[s].1;
                    let key = match (to.is_some_and(|t| refers_to(t, &source.info.name)) && by_pk, from_info.optional) {
                        (true, _) => quote_spanned!(at=> #db::__query::ref_index_key::<#source_path, _, _>(#path::#c, #value)),
                        (false, false) => quote_spanned!(at=> #db::__query::index_key(#path::#c, #value)),
                        (false, true) => quote_spanned!(at=> #db::__query::opt_index_key(#path::#c, #value)),
                    };
                    quote!(#db::__query::join_all::<#path>(#tx, #index, #key)?)
                }
            };
            let row_k = &rows[k];
            body = quote!(for #row_k in #found { #body });
        }
        let (row0, row) = (&rows[0], self.row());
        let keys = (0..self.models.len()).map(|k| {
            let n = syn::Index::from(k);
            quote!(#db::__query::pk_bytes(&#row.#n))
        });
        quote!(.__join(
            move |#tx: &mut #db::Tx<'_>, #row0: #model| -> ::core::result::Result<::std::vec::Vec<#row_type>, #db::Error> {
                let mut out = ::std::vec::Vec::new();
                #body
                ::core::result::Result::Ok(out)
            },
            |#row: &#row_type| &#row.0,
            |#row: &#row_type| ::std::vec![#(#keys),*],
        ))
    }

    /// `select_count` from a number the database keeps, where it can.
    fn count(&mut self, plan: &Plan) -> Option<TokenStream> {
        if !plan.counted_by_key() {
            return None;
        }
        let (db, model) = (self.db.clone(), self.model().clone());
        let tx = Ident::new("tx", Span::mixed_site());
        match &plan.access {
            Access::Full => Some(quote!(.__count(move |#tx: &mut #db::Tx<'_>| #tx.count::<#model>()))),
            Access::Range { key: key @ KeyRef::Index(name), range } if range.eq.len() == self.parts(key).0 => {
                let parts: Vec<TokenStream> = range.eq.iter().enumerate().map(|(i, v)| self.value_key(key, i, v)).collect();
                let k = if self.parts(key).1 { quote!((#(#parts,)*)) } else { quote!(#(#parts)*) };
                let c = self.index_const(name);
                let key_name = self.fresh(Span::call_site());
                self.lets.push(quote!(let #key_name = #k;));
                Some(quote!(.__count(move |#tx: &mut #db::Tx<'_>| #tx.count_by(#c, &#key_name))))
            }
            _ => None,
        }
    }

    /// A path in the query, with its spans.
    fn path(&self, p: &q::Path) -> TokenStream {
        let segments = p.segments.iter().map(|s| Ident::new(&s.text, self.span(s.at)));
        quote!(#(#segments)::*)
    }
}

/// `tokens`, all at `at`.
fn respan(tokens: TokenStream, at: Span) -> TokenStream {
    tokens
        .into_iter()
        .map(|mut t| {
            t.set_span(at);
            t
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lexed(t: TokenStream) -> Vec<TokKind> {
        let mut l = Lexed::default();
        l.lex(t).unwrap();
        l.toks.into_iter().map(|t| t.kind).collect()
    }

    #[test]
    fn a_calls_tokens_become_the_parsers() {
        use TokKind::*;
        assert_eq!(
            lexed(quote!(FROM shop::Product WHERE stock <= -5 AND (r#type != "x" OR n IN {ids}) LIMIT 2)),
            vec![
                Word("FROM".into()), Word("shop".into()), Punct("::"), Word("Product".into()), Word("WHERE".into()), Word("stock".into()), Punct("<="), Number("-5".into()), Word("AND".into()),
                Punct("("), Word("type".into()), Punct("!="), Str("x".into()), Word("OR".into()), Word("n".into()), Word("IN".into()), Hole { index: 0, text: "ids".into() }, Punct(")"),
                Word("LIMIT".into()), Number("2".into()),
            ]
        );
        assert_eq!(lexed("a <> 1.5".parse().unwrap()), vec![Word("a".into()), Punct("!="), Number("1.5".into())]);
        let mut l = Lexed::default();
        assert!(l.lex(quote!(a == 1)).unwrap_err().to_string().contains("`==`"));
        assert!(Lexed::default().lex(quote!(a = 'x')).unwrap_err().to_string().contains("double quotes"));
    }
}
