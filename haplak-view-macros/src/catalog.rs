//! A crate's Fluent catalogue (`locales/{locale}/*.ftl`), read at build
//! time: `catalogue!()` embeds it, and `t(...)` in templates and `msg!`
//! check their keys and arguments against it.  Every locale must define
//! the same messages, so a missing translation is a build error, except a
//! regional variant (`en-US`), which defines only the messages that differ
//! from a complete locale of its language (`en-GB`), and borrows the rest.

use fluent_syntax::ast::{self, Entry, Expression, InlineExpression, Pattern, PatternElement};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

/// One crate's locales: each message's variables, by locale.
pub struct Catalog {
    /// `(locale, path relative to the crate, absolute path)`.
    pub files: Vec<(String, String, PathBuf)>,
    pub locales: BTreeMap<String, BTreeMap<String, BTreeSet<String>>>,
}

/// The catalogue of the crate being built (`None` without `locales/`).
pub fn for_crate() -> Result<Option<Arc<Catalog>>, String> {
    let dir = std::env::var("CARGO_MANIFEST_DIR").map_err(|_| "CARGO_MANIFEST_DIR is not set".to_string())?;
    let root = Path::new(&dir).join("locales");
    if !root.is_dir() {
        return Ok(None);
    }
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, Arc<Catalog>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if let Some(c) = cache.lock().unwrap().get(&root) {
        return Ok(Some(c.clone()));
    }
    let c = Arc::new(load(&root)?);
    cache.lock().unwrap().insert(root, c.clone());
    Ok(Some(c))
}

fn load(root: &Path) -> Result<Catalog, String> {
    let mut files = Vec::new();
    let mut locales = BTreeMap::new();
    let mut dirs: Vec<_> = std::fs::read_dir(root).map_err(|e| format!("reading locales/: {e}"))?.filter_map(|e| e.ok()).filter(|e| e.path().is_dir()).collect();
    dirs.sort_by_key(|e| e.file_name());
    for d in dirs {
        let tag = d.file_name().to_string_lossy().to_string();
        let mut ftl: Vec<_> = std::fs::read_dir(d.path()).map_err(|e| format!("reading locales/{tag}: {e}"))?.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "ftl")).collect();
        ftl.sort();
        let messages: &mut BTreeMap<String, BTreeSet<String>> = locales.entry(tag.clone()).or_default();
        for path in ftl {
            let rel = format!("locales/{tag}/{}", path.file_name().unwrap_or_default().to_string_lossy());
            let src = std::fs::read_to_string(&path).map_err(|e| format!("reading {rel}: {e}"))?;
            let res = fluent_syntax::parser::parse(src.as_str()).map_err(|(_, errs)| {
                let first = &errs[0];
                let line = src[..first.pos.start.min(src.len())].matches('\n').count() + 1;
                format!("{rel}:{line}: {:?}", first.kind)
            })?;
            for e in &res.body {
                if let Entry::Message(m) = e {
                    let mut vars = BTreeSet::new();
                    if let Some(p) = &m.value {
                        pattern_vars(p, &mut vars);
                    }
                    if messages.insert(m.id.name.to_string(), vars).is_some() {
                        return Err(format!("{rel}: {} is defined twice in {tag}", m.id.name));
                    }
                }
            }
            files.push((tag.clone(), rel, path));
        }
    }
    let c = Catalog { files, locales };
    c.check_parity()?;
    Ok(c)
}

fn pattern_vars(p: &Pattern<&str>, out: &mut BTreeSet<String>) {
    for el in &p.elements {
        if let PatternElement::Placeable { expression } = el {
            expression_vars(expression, out);
        }
    }
}

fn expression_vars(e: &Expression<&str>, out: &mut BTreeSet<String>) {
    match e {
        Expression::Inline(i) => inline_vars(i, out),
        Expression::Select { selector, variants } => {
            inline_vars(selector, out);
            for v in variants {
                pattern_vars(&v.value, out);
            }
        }
    }
}

fn inline_vars(i: &InlineExpression<&str>, out: &mut BTreeSet<String>) {
    match i {
        InlineExpression::VariableReference { id } => {
            out.insert(id.name.to_string());
        }
        InlineExpression::Placeable { expression } => expression_vars(expression, out),
        InlineExpression::FunctionReference { arguments, .. } => call_vars(arguments, out),
        InlineExpression::TermReference { arguments: Some(a), .. } => call_vars(a, out),
        _ => {}
    }
}

fn call_vars(a: &ast::CallArguments<&str>, out: &mut BTreeSet<String>) {
    for p in &a.positional {
        inline_vars(p, out);
    }
    for n in &a.named {
        inline_vars(&n.value, out);
    }
}

impl Catalog {
    /// Every locale defines the same messages, except a regional variant
    /// (`en-US`) when another locale of its language (`en-GB`) defines them
    /// all: the variant borrows what it leaves out.  A message only the
    /// variant defines is still a gap, in every other locale.
    fn check_parity(&self) -> Result<(), String> {
        let all: BTreeSet<&String> = self.locales.values().flat_map(|m| m.keys()).collect();
        let missing = |m: &BTreeMap<String, BTreeSet<String>>| -> Vec<&str> { all.iter().filter(|k| !m.contains_key(**k)).map(|k| k.as_str()).collect() };
        let complete: BTreeSet<&str> = self.locales.iter().filter(|(_, m)| missing(m).is_empty()).map(|(t, _)| language(t)).collect();
        let mut gaps = Vec::new();
        for (tag, m) in &self.locales {
            let lacks = missing(m);
            let borrows = region(tag) && complete.contains(language(tag));
            if !lacks.is_empty() && !borrows {
                gaps.push(format!("{tag} lacks {}", lacks.join(", ")));
            }
        }
        if gaps.is_empty() { Ok(()) } else { Err(format!("the locales differ: {}", gaps.join("; "))) }
    }

    /// `key` exists, and `given` supplies every variable it uses in any
    /// locale.
    pub fn check(&self, key: &str, given: &[String]) -> Result<(), String> {
        // A locale without it is a variant borrowing it (`check_parity`).
        let defined: Vec<&BTreeSet<String>> = self.locales.values().filter_map(|m| m.get(key)).collect();
        if defined.is_empty() {
            return Err(format!("no message {key:?} in locales/"));
        }
        let needed: BTreeSet<String> = defined.into_iter().flatten().cloned().collect();
        let missing: Vec<String> = needed.into_iter().filter(|v| !given.contains(v)).collect();
        if missing.is_empty() { Ok(()) } else { Err(format!("{key:?} needs {}", missing.iter().map(|v| format!("{v} = ...")).collect::<Vec<_>>().join(", "))) }
    }
}

/// A tag's language (`en` for `en-GB`).
fn language(tag: &str) -> &str {
    tag.split(['-', '_']).next().unwrap_or("")
}

/// Whether a tag names more than a language (`en-US`, not `en`).
fn region(tag: &str) -> bool {
    tag.contains(['-', '_'])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A `locales/` directory holding `files` (`(locale, source)`), loaded.
    fn catalog(name: &str, files: &[(&str, &str)]) -> Result<Catalog, String> {
        let root = std::env::temp_dir().join(format!("haplak-catalog-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for (tag, src) in files {
            std::fs::create_dir_all(root.join(tag)).unwrap();
            std::fs::write(root.join(tag).join("app.ftl"), src).unwrap();
        }
        let c = load(&root);
        std::fs::remove_dir_all(&root).unwrap();
        c
    }

    const GB: &str = "cart = Basket\nhello = Hello, { $name }!\n";
    const FR: &str = "cart = Panier\nhello = Bonjour, { $name } !\n";

    #[test]
    fn a_regional_variant_defines_only_what_differs() {
        let c = catalog("variant", &[("en-GB", GB), ("en-US", "cart = Cart\n"), ("fr", FR)]).unwrap();
        assert!(c.check("hello", &["name".into()]).is_ok());
        assert!(c.check("hello", &[]).is_err());
    }

    #[test]
    fn other_gaps_are_still_build_errors() {
        let e = |name, files: &[(&str, &str)]| catalog(name, files).err().unwrap_or_default();
        // fr has no complete French to borrow from.
        assert!(e("fr", &[("en-GB", GB), ("fr", "cart = Panier\n")]).contains("fr lacks hello"));
        // Nor does en-US, when en-GB is the one lacking a message.
        assert!(e("both", &[("en-GB", "cart = Basket\n"), ("en-US", "hello = Hi, { $name }!\n")]).contains("en-GB lacks hello"));
        // A message only the variant has is a gap everywhere else.
        assert!(e("extra", &[("en-GB", GB), ("en-US", "trolley = Cart\n"), ("fr", FR)]).contains("en-GB lacks trolley"));
        // A language without a region can't borrow.
        assert!(e("bare", &[("en-GB", GB), ("en", "cart = Cart\n")]).contains("en lacks hello"));
    }
}
