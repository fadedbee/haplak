//! `haplak check-pure`'s rules: what a file of Rust names, and whether pure code may.
//!
//! **Pure code never names impure code.** So a file under `src/pure/` may name its own crate's
//! `pure` and no more of it, the libraries on [`ALLOWED`] (or in the app's `pure.json`), and
//! another Haplak crate's `pure`. Calls to the standard library's impure parts are Clippy's to
//! find: `clippy.toml` lists them.
//!
//! And a **hint** for a file elsewhere that would pass, and names nothing on that list: it could
//! be moved into `pure`.
//!
//! The source is read as tokens, not as syntax, so that what a macro is given (`quote!`, `html!`,
//! `query!`) is looked at too. Comments and docs aren't tokens that name anything. It goes by
//! names alone: a method called on a value isn't followed to where it's defined.

use proc_macro2::{Delimiter, Spacing, TokenStream, TokenTree};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// What pure code may name of other crates: a whole crate, or a path in it and all below.
/// Each only works something out from what it's given. (What some do besides, such as reading
/// the clock, `clippy.toml` bans by name.)
pub const ALLOWED: &[&str] = &[
    "aes_gcm",
    "ammonia",
    "base64",
    "chrono",
    "clap::ArgAction",
    "clap::Args",
    "clap::FromArgMatches",
    "clap::ValueEnum",
    "clap::builder",
    "fixed_decimal",
    "flate2",
    "fluent_bundle",
    "fluent_syntax",
    "icu_calendar",
    "icu_datetime",
    "icu_decimal",
    "icu_locale_core",
    "icu_time",
    "imap_codec",
    "intl_memoizer",
    "jiff",
    "mail_parser",
    "postcard",
    "proc_macro2",
    "ring::aead",
    "ring::digest",
    "ring::hkdf",
    "ring::hmac",
    "roxmltree",
    "serde",
    "serde_json",
    "sha2",
    "smtp_proto",
    "unic_langid",
    "writeable",
    "zeroize",
    "zstd",
    // Haplak's own: the types a model or a message is made of, and the macros that make them.
    // (`haplak_db_query` and `haplak_message` are all pure.)
    "haplak_db_query",
    "haplak_message",
    "haplak_view_macros",
    "haplak::FormData",
    "haplak::Template",
    "haplak::catalogue",
    "haplak::clap::ArgAction",
    "haplak::clap::Args",
    "haplak::clap::ValueEnum",
    "haplak::config::defaults",
    "haplak::db_view",
    "haplak::embedded",
    "haplak::model",
    "haplak::msg",
    "haplak::routes",
    "haplak::auth::User",
    "haplak::consensus::AppData",
    "haplak::consensus::AppRecord",
    "haplak::consensus::PeerStatus",
    "haplak::consensus::Status",
    "haplak::consensus::Verdict",
    "haplak_config::DeployConfig",
    "haplak_config::DevConfig",
    "haplak_config::Full",
    "haplak_config::Host",
    "haplak_config::Layout",
    "haplak_config::Network",
    "haplak_config::Open",
    "haplak_config::Place",
    "haplak_config::RouteConfig",
    "haplak_config::TcpLimits",
    "haplak_config::is_staging",
    "haplak_config::overlay",
    "haplak_config::pure",
    "haplak_config::staging_zone",
    "haplak_consensus::AppData",
    "haplak_consensus::AppRecord",
    "haplak_consensus::PeerStatus",
    "haplak_consensus::Status",
    "haplak_consensus::Verdict",
    "haplak::db::AgreedTime",
    "haplak::db::Amount",
    "haplak::db::Blob",
    "haplak::db::ClusterTime",
    "haplak::db::Date",
    "haplak::db::Describe",
    "haplak::db::Encoding",
    "haplak::db::Error",
    "haplak::db::ExternalTime",
    "haplak::db::FailingDeadline",
    "haplak::db::FieldDef",
    "haplak::db::FieldsDef",
    "haplak::db::Id",
    "haplak::db::IndexInfo",
    "haplak::db::Key",
    "haplak::db::KeyRange",
    "haplak::db::Model",
    "haplak::db::Models",
    "haplak::db::NotADate",
    "haplak::db::OnDelete",
    "haplak::db::Ref",
    "haplak::db::RefDef",
    "haplak::db::Reference",
    "haplak::db::Schema",
    "haplak::db::Shape",
    "haplak::db::TableId",
    "haplak::db::TimeSource",
    "haplak::db::ToKey",
    "haplak::db::embedded",
    "haplak::db::lower",
    "haplak::db::model",
    "haplak::db::refused",
    "haplak::db::view",
    "haplak_db::AgreedTime",
    "haplak_db::Amount",
    "haplak_db::Blob",
    "haplak_db::ClusterTime",
    "haplak_db::Date",
    "haplak_db::Describe",
    "haplak_db::Encoding",
    "haplak_db::Error",
    "haplak_db::ExternalTime",
    "haplak_db::FailingDeadline",
    "haplak_db::FieldDef",
    "haplak_db::FieldsDef",
    "haplak_db::Id",
    "haplak_db::IndexInfo",
    "haplak_db::Key",
    "haplak_db::KeyRange",
    "haplak_db::Model",
    "haplak_db::Models",
    "haplak_db::NotADate",
    "haplak_db::OnDelete",
    "haplak_db::Ref",
    "haplak_db::RefDef",
    "haplak_db::Reference",
    "haplak_db::Schema",
    "haplak_db::Shape",
    "haplak_db::TableId",
    "haplak_db::TimeSource",
    "haplak_db::ToKey",
    "haplak_db::embedded",
    "haplak_db::lower",
    "haplak_db::model",
    "haplak_db::refused",
    "haplak_db::view",
    "haplak::view::Catalogue",
    "haplak::view::Form",
    "haplak::view::Lang",
    "haplak::view::Message",
    "haplak::view::Money",
    "haplak::view::Network",
    "haplak::view::Params",
    "haplak::view::Rehome",
    "haplak::view::Rendered",
    "haplak::view::Template",
    "haplak::view::Timestamp",
    "haplak::view::encode_segment",
    "haplak::view::escape",
    "haplak::view::msg",
    "haplak::view::routes",
    "haplak_view::Catalogue",
    "haplak_view::Form",
    "haplak_view::Lang",
    "haplak_view::Message",
    "haplak_view::Money",
    "haplak_view::Network",
    "haplak_view::Params",
    "haplak_view::Rehome",
    "haplak_view::Rendered",
    "haplak_view::Template",
    "haplak_view::Timestamp",
    "haplak_view::encode_segment",
    "haplak_view::escape",
    "haplak_view::msg",
    "haplak_view::routes",
];

/// What an app's `pure.json` adds, each with a reason.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Extra {
    /// Libraries, or paths in them, that pure code may name.
    pub allow: BTreeSet<String>,
    /// Files outside `pure` that are to have no hint.
    pub outside: BTreeSet<String>,
}

impl Extra {
    /// From `pure.json`'s text.
    pub fn parse(json: &str) -> Result<Extra, String> {
        let value: Value = serde_json::from_str(json).map_err(|e| e.to_string())?;
        let object = value.as_object().ok_or("it should be an object")?;
        let mut extra = Extra::default();
        for (key, entries) in object {
            let into = match key.as_str() {
                "allow" => &mut extra.allow,
                "outside" => &mut extra.outside,
                _ => {
                    return Err(format!(
                        "{key:?} isn't one of its fields: they are \"allow\" and \"outside\""
                    ));
                }
            };
            for (name, reason) in entries
                .as_object()
                .ok_or_else(|| format!("{key:?} should be an object, of names and reasons"))?
            {
                if reason.as_str().is_none_or(|r| r.trim().is_empty()) {
                    return Err(format!("{key:?}: {name:?} needs a reason, in quotes"));
                }
                // A library may be named as Cargo does, with hyphens.
                into.insert(if key == "allow" {
                    name.replace('-', "_")
                } else {
                    name.clone()
                });
            }
        }
        Ok(extra)
    }
}

/// The crates a `Cargo.toml` depends on, as Rust names them (`haplak_db`), and its own.
pub fn crates(cargo_toml: &str) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    let mut section = String::new();
    for line in cargo_toml.lines().map(str::trim) {
        if let Some(header) = line.strip_prefix('[') {
            section = header.trim_end_matches(']').to_string();
            // `[dependencies.haplak]`
            if let Some((before, name)) = section.rsplit_once('.')
                && before.ends_with("dependencies")
            {
                found.insert(name.trim_matches('"').replace('-', "_"));
            }
        } else if (section == "package" || section == "lib")
            && let Some(("name", name)) = line.split_once('=').map(|(k, v)| (k.trim(), v.trim()))
        {
            found.insert(name.trim_matches('"').replace('-', "_"));
        } else if section.ends_with("dependencies")
            && let Some((key, _)) = line.split_once('=')
        {
            // `haplak = { .. }`, or `haplak.workspace = true`
            let name = key
                .split('.')
                .next()
                .unwrap_or(key)
                .trim()
                .trim_matches('"');
            if !name.is_empty() && !name.starts_with('#') {
                found.insert(name.replace('-', "_"));
            }
        }
    }
    found
}

/// What `clippy.toml` bans, whatever the kind: each entry's `path`.
pub fn banned(clippy_toml: &str) -> BTreeSet<String> {
    let entries = clippy_toml
        .lines()
        .filter(|l| !l.trim_start().starts_with('#'));
    entries
        .filter_map(|l| l.split_once("path = \"")?.1.split_once('"'))
        .map(|(path, _)| path.to_string())
        .collect()
}

/// A crate's source, to be checked.
#[derive(Debug, Default)]
pub struct Source {
    /// Its files, by path from its root (`src/pure/stock.rs`), with their text.
    pub files: BTreeMap<String, String>,
    pub crates: BTreeSet<String>,
    pub banned: BTreeSet<String>,
    pub extra: Extra,
}

/// What was found.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// Pure code naming what it may not: `src/pure/stock.rs:12: names crate::seed, ...`.
    pub errors: Vec<String>,
    /// Files that could move into `pure`.
    pub hints: Vec<String>,
}

/// Where pure code is, from a crate's root.
const PURE: &str = "src/pure";

/// Checks every file of `source`. An `Err` is a file that isn't Rust.
pub fn check(source: &Source) -> Result<Report, String> {
    let mut report = Report::default();
    for (path, text) in &source.files {
        let named = names(path, text)?;
        if path.starts_with("src/pure/") || path == "src/pure.rs" {
            for n in &named.paths {
                if let Some(why) = refused(source, n) {
                    report
                        .errors
                        .push(format!("{path}:{}: names {}, {why}", n.line, n.shown()));
                }
            }
            for line in &named.foreign {
                report.errors.push(format!(
                    "{path}:{line}: declares foreign functions, which nothing here can check"
                ));
            }
        } else if could_move(source, path, &named) {
            report.hints.push(format!(
                "{path} uses nothing impure: it could move to {PURE}/"
            ));
        }
    }
    Ok(report)
}

/// Why pure code may not name `n`, if it may not.
fn refused(source: &Source, n: &Named) -> Option<String> {
    let first = n.path.first()?.as_str();
    if first == "crate" {
        return (n.path.get(1).is_none_or(|m| m != "pure")).then(|| "which isn't in pure".into());
    }
    if !source.crates.contains(first) {
        return None; // the standard library's (Clippy's to check), or a name of this file's own
    }
    if n.path.get(1).is_some_and(|m| m == "pure") && first.starts_with("haplak") {
        return None;
    }
    let full = n.path.join("::");
    let listed = |entry: &str| {
        full == entry
            || full
                .strip_prefix(entry)
                .is_some_and(|rest| rest.starts_with("::"))
    };
    if ALLOWED.iter().copied().any(listed) || source.extra.allow.iter().any(|e| listed(e)) {
        return None;
    }
    // `use haplak::db;`: what is used of it is looked at where it's used.
    let above = |entry: &str| {
        entry
            .strip_prefix(&full)
            .is_some_and(|rest| rest.starts_with("::"))
    };
    if n.is_import && ALLOWED.iter().copied().any(above) {
        return None;
    }
    let what = if ALLOWED.iter().any(|a| a.starts_with(&format!("{first}::"))) {
        "which isn't one of the parts of it that pure code may use"
    } else {
        "a library that isn't on the list of pure ones"
    };
    Some(format!(
        "{what} (if it only works things out, say so in pure.json)"
    ))
}

/// Whether a file outside `pure` is to have a hint.
fn could_move(source: &Source, path: &str, named: &Names) -> bool {
    let joins = matches!(path, "src/lib.rs" | "src/main.rs")
        || path.starts_with("src/bin/")
        || !path.starts_with("src/");
    !joins
        && named.has_items
        && named.foreign.is_empty()
        && !source.extra.outside.contains(path)
        && named.paths.iter().all(|n| {
            (is_own(source, path, n) || refused(source, n).is_none()) && !is_banned(source, n)
        })
        && !named
            .methods
            .iter()
            .any(|m| source.banned.iter().any(|b| method_of(b) == Some(m)))
}

/// Whether `n` is in the file at `path` itself, as its tests' `use super::*` is: that would move
/// with it. A module below it, in a file of its own, wouldn't.
fn is_own(source: &Source, path: &str, n: &Named) -> bool {
    let module = module_of(path);
    let Some(rest) = n
        .path
        .strip_prefix(&["crate".to_string()][..])
        .and_then(|p| p.strip_prefix(&module[..]))
    else {
        return false;
    };
    let below = |name: &String| {
        let dir = format!("src/{}/{name}", module.join("/"));
        source.files.contains_key(&format!("{dir}.rs"))
            || source.files.contains_key(&format!("{dir}/mod.rs"))
    };
    !rest.first().is_some_and(below)
}

/// Whether `n` is something `clippy.toml` bans, or part of it.
fn is_banned(source: &Source, n: &Named) -> bool {
    let full = n.path.join("::");
    source.banned.iter().any(|b| {
        let (_, last) = b.rsplit_once("::").unwrap_or(("", b));
        full == *b
            || full
                .strip_prefix(b.as_str())
                .is_some_and(|rest| rest.starts_with("::"))
            || (n.is_macro && n.path.len() == 1 && full == last)
    })
}

/// The name that a banned method is called by on a value (`std::path::Path::exists`'s is
/// `exists`). Only the standard library's: the others banned (`jiff::Timestamp::now`) are called
/// by their path, and `.get()` is many other things besides `jiff::tz::TimeZone::get`.
fn method_of(banned: &str) -> Option<&str> {
    let banned = banned.strip_prefix("std::")?;
    let (of, name) = banned.rsplit_once("::")?;
    let kind = of.rsplit("::").next()?;
    (kind.starts_with(char::is_uppercase) && name.starts_with(char::is_lowercase)).then_some(name)
}

/// One path a file names, in full: imports are followed, and `super` and `self` resolved.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Named {
    path: Vec<String>,
    line: usize,
    is_macro: bool,
    is_import: bool,
}

impl Named {
    fn shown(&self) -> String {
        self.path.join("::")
    }
}

/// What a file names.
#[derive(Debug, Default)]
struct Names {
    paths: Vec<Named>,
    /// The methods it calls, by name.
    methods: BTreeSet<String>,
    /// The lines of its `extern "C" { .. }` blocks: functions from outside Rust.
    foreign: Vec<usize>,
    /// Whether it has more than `mod` and `use` lines.
    has_items: bool,
}

/// The module that the file at `path` is: `src/pure/models/order.rs` is `pure::models::order`.
fn module_of(path: &str) -> Vec<String> {
    let inside = path.strip_prefix("src/").unwrap_or(path);
    let inside = inside.strip_suffix(".rs").unwrap_or(inside);
    let mut parts: Vec<String> = inside.split('/').map(str::to_string).collect();
    if parts
        .last()
        .is_some_and(|l| l == "mod" || (parts.len() == 1 && (l == "lib" || l == "main")))
    {
        parts.pop();
    }
    parts
}

/// What `text`, the file at `path`, names.
fn names(path: &str, text: &str) -> Result<Names, String> {
    let tokens: TokenStream = text.parse().map_err(|e| format!("{path}: {e}"))?;
    let mut names = Names::default();
    let mut scope = Scope {
        module: module_of(path),
        imports: BTreeMap::new(),
    };
    walk(tokens, &mut scope, &mut names);
    Ok(names)
}

/// Where in a crate some tokens are.
#[derive(Clone)]
struct Scope {
    module: Vec<String>,
    /// What each imported name stands for, in full.
    imports: BTreeMap<String, Vec<String>>,
}

impl Scope {
    /// `path` from the crate's root (`crate::..`), or as it is, if it starts at a crate.
    fn resolve(&self, path: &[String]) -> Vec<String> {
        let mut at = self.module.clone();
        let mut rest = path;
        let mut relative = false;
        while let Some(first) = rest.first() {
            match first.as_str() {
                "self" => {}
                "super" => {
                    at.pop();
                }
                _ => break,
            }
            relative = true;
            rest = &rest[1..];
        }
        if relative {
            return std::iter::once("crate".to_string())
                .chain(at)
                .chain(rest.iter().cloned())
                .collect();
        }
        match path.first().and_then(|first| self.imports.get(first)) {
            Some(full) => full.iter().chain(&path[1..]).cloned().collect(),
            None => path.to_vec(),
        }
    }
}

/// Tokens, with a way to look ahead.
type Tokens = std::iter::Peekable<std::vec::IntoIter<TokenTree>>;

fn is_punct(t: Option<&TokenTree>, c: char) -> bool {
    matches!(t, Some(TokenTree::Punct(p)) if p.as_char() == c)
}

/// Takes `::`, if it's next.
fn take_colons(tokens: &mut Tokens) -> bool {
    let joint = matches!(tokens.peek(), Some(TokenTree::Punct(p)) if p.as_char() == ':' && p.spacing() == Spacing::Joint);
    if joint {
        tokens.next();
        tokens.next();
    }
    joint
}

/// Notes everything that `stream` names.
fn walk(stream: TokenStream, scope: &mut Scope, names: &mut Names) {
    let all: Vec<TokenTree> = stream.into_iter().collect();
    // Imports count throughout their module, before and after they're written.
    let mut tokens = all.clone().into_iter().peekable();
    while let Some(t) = tokens.next() {
        if matches!(&t, TokenTree::Ident(i) if i == "use") && !is_punct(tokens.peek(), '<') {
            imports(&mut tokens, Vec::new(), scope, names);
        }
    }
    let mut tokens = all.into_iter().peekable();
    let (mut after_dot, mut dots) = (false, 0);
    while let Some(t) = tokens.next() {
        // One dot: `..Default::default()` calls no method.
        dots = if is_punct(Some(&t), '.') { dots + 1 } else { 0 };
        match t {
            TokenTree::Group(g) => walk(g.stream(), &mut scope.clone(), names),
            TokenTree::Ident(i) => {
                let word = i.to_string();
                let word = word.strip_prefix("r#").unwrap_or(&word).to_string();
                match word.as_str() {
                    "use" if !is_punct(tokens.peek(), '<') => {
                        // Looked at above.
                        while tokens.next().is_some_and(|t| !is_punct(Some(&t), ';')) {}
                    }
                    "mod" => {
                        let Some(TokenTree::Ident(name)) = tokens.next() else {
                            continue;
                        };
                        if let Some(TokenTree::Group(g)) = tokens.peek()
                            && g.delimiter() == Delimiter::Brace
                        {
                            let mut inner = Scope {
                                module: scope.module.clone(),
                                imports: BTreeMap::new(),
                            };
                            inner.module.push(name.to_string());
                            // `use super::*` brings the names imported around it, too.
                            inner.imports.clone_from(&scope.imports);
                            walk(g.stream(), &mut inner, names);
                            tokens.next();
                        }
                    }
                    "extern" => {
                        if let Some(TokenTree::Literal(_)) = tokens.peek() {
                            tokens.next();
                        }
                        if matches!(tokens.peek(), Some(TokenTree::Group(g)) if g.delimiter() == Delimiter::Brace)
                        {
                            names.foreign.push(i.span().start().line);
                        }
                    }
                    _ if after_dot => {
                        names.methods.insert(word);
                    }
                    _ => {
                        if matches!(
                            word.as_str(),
                            "fn" | "struct"
                                | "enum"
                                | "const"
                                | "static"
                                | "trait"
                                | "impl"
                                | "type"
                                | "macro_rules"
                        ) {
                            names.has_items = true;
                        }
                        let line = i.span().start().line;
                        let mut path = vec![word];
                        while take_colons(&mut tokens) {
                            match tokens.peek() {
                                Some(TokenTree::Ident(next)) => {
                                    path.push(next.to_string());
                                    tokens.next();
                                }
                                _ => break,
                            }
                        }
                        let is_macro = is_punct(tokens.peek(), '!');
                        let alone =
                            path.len() == 1 && !is_macro && !scope.imports.contains_key(&path[0]);
                        // A name by itself is this file's own, or was looked at where it was imported.
                        if !alone && (path.len() > 1 || is_macro) {
                            names.paths.push(Named {
                                path: scope.resolve(&path),
                                line,
                                is_macro,
                                is_import: false,
                            });
                        }
                    }
                }
            }
            _ => {}
        }
        after_dot = dots == 1;
    }
}

/// Notes what a `use` imports, from after the word `use` (or inside one of its braces), each
/// path being under `prefix`.
fn imports(tokens: &mut Tokens, prefix: Vec<String>, scope: &mut Scope, names: &mut Names) {
    let mut path = prefix.clone();
    let mut line = 0;
    let mut note = |path: &[String], known_as: Option<String>, line: usize, scope: &mut Scope| {
        if path.len() <= prefix.len() && known_as.is_none() {
            return;
        }
        // `use a::{self}` is `a`.
        let path = if path.len() > 1 && path.last().is_some_and(|l| l == "self") {
            &path[..path.len() - 1]
        } else {
            path
        };
        let full = scope.resolve(path);
        let name = known_as
            .or_else(|| path.last().cloned())
            .unwrap_or_default();
        if name != "_" && name != "*" {
            scope.imports.insert(name, full.clone());
        }
        names.paths.push(Named {
            path: full,
            line,
            is_macro: false,
            is_import: true,
        });
    };
    let mut groups = Vec::new();
    while let Some(t) = tokens.next() {
        match t {
            TokenTree::Ident(i) if i == "as" => {
                if let Some(TokenTree::Ident(name)) = tokens.next() {
                    note(&path, Some(name.to_string()), line, scope);
                    path.clone_from(&prefix);
                }
            }
            TokenTree::Ident(i) => {
                line = i.span().start().line;
                path.push(i.to_string());
            }
            TokenTree::Group(g) => {
                groups.push((g.stream(), std::mem::replace(&mut path, prefix.clone())));
            }
            TokenTree::Punct(p) if p.as_char() == '*' => path.push("*".into()),
            TokenTree::Punct(p) if p.as_char() == ',' => {
                note(&path, None, line, scope);
                path.clone_from(&prefix);
            }
            TokenTree::Punct(p) if p.as_char() == ';' => break,
            _ => {}
        }
    }
    note(&path, None, line, scope);
    for (stream, under) in groups {
        let inside: Vec<TokenTree> = stream.into_iter().collect();
        imports(&mut inside.into_iter().peekable(), under, scope, names);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A shop with `files`, which depends on `haplak`, `serde` and `reqwest`.
    fn shop(files: &[(&str, &str)]) -> Source {
        Source {
            files: files
                .iter()
                .map(|(path, text)| (path.to_string(), text.to_string()))
                .collect(),
            crates: crates(
                "[package]\nname = \"shop\"\n[dependencies]\nhaplak = \"0.5\"\nserde.workspace = true\nreqwest = { version = \"0.13\" }\n",
            ),
            banned: banned(
                "disallowed-methods = [\n  { path = \"std::time::SystemTime::now\", reason = \"the clock\" },\n  { path = \"std::path::Path::exists\" },\n]\n\
                 disallowed-macros = [{ path = \"std::println\" }]\ndisallowed-types = [{ path = \"haplak_db::Tx\" }]\n",
            ),
            extra: Extra::default(),
        }
    }

    /// What is wrong with `text`, as `src/pure/stock.rs`.
    fn wrong(text: &str) -> Vec<String> {
        check(&shop(&[("src/pure/stock.rs", text)])).unwrap().errors
    }

    /// The files hinted at, of `files`.
    fn hinted(source: &Source) -> Vec<String> {
        let report = check(source).unwrap();
        assert_eq!(report.errors, Vec::<String>::new());
        report
            .hints
            .iter()
            .map(|h| h.split(' ').next().unwrap().to_string())
            .collect()
    }

    #[test]
    fn pure_code_may_name_pure_code_and_the_libraries_listed() {
        let text = "
            //! See crate::seed.
            use super::card::{self, Card};
            use crate::pure::models::{Product, Stock as Shelf};
            use haplak::db::{ClusterTime, Ref};
            use haplak::clap;
            use serde::{Deserialize, Serialize};
            use std::collections::BTreeMap;
            /// As crate::orders does.
            #[derive(Serialize, haplak::Template, clap::Args)]
            pub struct Low(Shelf);
            pub fn low(s: &[Shelf], find: impl Fn(Ref<Product>) -> bool) -> usize { s.len() }
            fn wire() { haplak_smtp::pure::reply::parse(\"crate::seed\"); }
            mod tests { use super::*; fn f() { super::low(&[], |_| true); super::super::card::check(); } }
        ";
        assert_eq!(wrong(text), Vec::<String>::new());
    }

    #[test]
    fn a_path_out_of_pure_is_found_however_it_is_written() {
        assert_eq!(
            wrong("\nfn f() { crate::seed::fill(); }"),
            ["src/pure/stock.rs:2: names crate::seed::fill, which isn't in pure"]
        );
        // A super that climbs out, of a file and of a module in it.
        assert_eq!(wrong("use super::super::seed;").len(), 1);
        assert_eq!(wrong("use super::card;").len(), 0);
        assert_eq!(
            wrong("mod tests { fn f() { super::super::super::seed::fill() } }").len(),
            1
        );
        // Inside a macro, where Rust's own parsers don't look.
        assert_eq!(
            wrong("fn f() { assert_eq!(1, crate::seed::count()); }").len(),
            1
        );
        assert_eq!(
            wrong("fn f() { html!{ <p>{ crate::seed::count() }</p> } }").len(),
            1
        );
        // In braces, and all of it.
        assert_eq!(
            wrong("use crate::{pure::card, seed::{fill, empty}};").len(),
            2
        );
        assert_eq!(wrong("use crate::*;").len(), 1);
    }

    #[test]
    fn a_renamed_import_and_a_re_export_are_followed() {
        let found = wrong("use crate::shell as x;\nfn f() { x::run(); }");
        assert_eq!(found.len(), 2, "{found:?}");
        assert!(
            found[1].contains(":2: names crate::shell::run"),
            "{found:?}"
        );
        assert_eq!(wrong("pub use crate::shell::run;").len(), 1);
        assert_eq!(
            wrong("use haplak::db as store;\nfn f(t: &store::Tx) {}").len(),
            1
        );
    }

    #[test]
    fn a_library_not_listed_is_found_unless_pure_json_has_it() {
        let text = "fn f(u: reqwest::Url) {}";
        let found = wrong(text);
        assert!(
            found[0].contains("reqwest::Url, a library that isn't on the list"),
            "{found:?}"
        );
        assert!(wrong("use haplak::db::Database;")[0].contains("isn't one of the parts of it"));
        let mut source = shop(&[("src/pure/stock.rs", text)]);
        source.extra =
            Extra::parse(r#"{ "allow": { "reqwest::Url": "takes an address apart" } }"#).unwrap();
        assert_eq!(check(&source).unwrap(), Report::default());
        // Named as Cargo names it, or as Rust does.
        source.crates.insert("some_parser".into());
        source
            .files
            .insert("src/pure/tea.rs".into(), "use some_parser::parse;".into());
        assert_eq!(check(&source).unwrap().errors.len(), 1);
        source.extra.allow.extend(
            Extra::parse(r#"{ "allow": { "some-parser": "parses text" } }"#)
                .unwrap()
                .allow,
        );
        assert_eq!(check(&source).unwrap(), Report::default());
    }

    #[test]
    fn a_foreign_function_is_found() {
        assert_eq!(
            wrong("unsafe extern \"C\" { fn getpid() -> i32; }").len(),
            1
        );
        assert_eq!(
            hinted(&shop(&[(
                "src/disk.rs",
                "unsafe extern \"C\" { fn getpid() -> i32; }"
            )])),
            Vec::<String>::new()
        );
        assert_eq!(
            wrong("pub extern \"C\" fn twice(n: i32) -> i32 { n * 2 }").len(),
            0
        );
    }

    #[test]
    fn a_file_that_could_move_has_a_hint() {
        let card = "use crate::pure::models::Stock;\npub struct Card(Stock);\nmod tests { use super::*; fn f(c: Card) {} }";
        assert_eq!(
            hinted(&shop(&[("src/components.rs", card)])),
            ["src/components.rs"]
        );
        // Unless pure.json says why it stays.
        let mut source = shop(&[("src/components.rs", card)]);
        source.extra =
            Extra::parse(r#"{ "outside": { "src/components.rs": "beside its pages" } }"#).unwrap();
        assert_eq!(hinted(&source), Vec::<String>::new());
    }

    #[test]
    fn a_file_that_could_not_move_has_none() {
        let none = Vec::<String>::new();
        for text in [
            "fn now() { std::time::SystemTime::now(); }",
            "use std::time::SystemTime;\nfn now() { SystemTime::now(); }",
            "fn there(p: &std::path::Path) -> bool { p.exists() }",
            "fn say() { println!(\"hello\"); }",
            "fn save(tx: &mut haplak::db::Tx) {}",
            "fn fill() { crate::seed::fill(); }",
            // No items of its own.
            "mod card;\npub use card::Card;",
        ] {
            assert_eq!(hinted(&shop(&[("src/orders.rs", text)])), none, "{text}");
        }
        // Files that join the parts, and those that aren't the app's own code.
        let plain = "pub fn twice(n: u32) -> u32 { n * 2 }";
        assert_eq!(
            hinted(&shop(&[
                ("src/lib.rs", plain),
                ("src/main.rs", plain),
                ("src/bin/x.rs", plain)
            ])),
            none
        );
        // A module that uses those below it stays, as they do.
        let files = [
            (
                "src/store/mod.rs",
                "mod edit;\nfn f() { self::edit::save(); }",
            ),
            ("src/store/edit.rs", "fn save(tx: &haplak::db::Tx) {}"),
        ];
        assert_eq!(hinted(&shop(&files)), none);
    }

    #[test]
    fn what_pure_json_may_say() {
        assert!(
            Extra::parse(r#"{ "allow": { "x": "" } }"#)
                .unwrap_err()
                .contains("needs a reason")
        );
        assert!(
            Extra::parse(r#"{ "alow": {} }"#)
                .unwrap_err()
                .contains("\"alow\" isn't one of its fields")
        );
        assert!(Extra::parse("[]").is_err());
        assert_eq!(Extra::parse("{}").unwrap(), Extra::default());
    }

    #[test]
    fn the_crates_a_manifest_names() {
        let toml = "[package]\nname = \"my-shop\"\n[dependencies]\n# a = \"1\"\nserde.workspace = true\n[target.'cfg(unix)'.dependencies]\nring = \"1\"\n[dev-dependencies.haplak-db]\npath = \"..\"\nversion = \"1\"\n";
        let found = crates(toml);
        assert_eq!(
            found.iter().map(String::as_str).collect::<Vec<_>>(),
            ["haplak_db", "my_shop", "ring", "serde"]
        );
    }
}
