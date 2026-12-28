//! `haplak check-pure`: reads a crate's source, and says where its `pure` names what isn't. The
//! rules are in [`crate::pure::purity`].

use crate::pure::purity::{Extra, Report, Source, banned, check, crates};
use std::path::Path;

/// What is banned, for an app that has no `clippy.toml`, nor any directory above it.
const CLIPPY: &str = include_str!("../embedded/minimal/clippy.toml");

/// Checks the crate in `dir`.
pub fn check_pure(dir: &Path) -> Result<Report, String> {
    let read =
        |path: &Path| std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()));
    let manifest = dir.join("Cargo.toml");
    if !manifest.exists() || !dir.join("src").is_dir() {
        return Err(format!(
            "{}: no Cargo.toml and src/ here (run this in the app's directory, or name it)",
            dir.display()
        ));
    }
    let extra = dir.join("pure.json");
    let mut source = Source {
        crates: crates(&read(&manifest)?),
        banned: banned(&clippy_toml(dir)?.map_or_else(|| Ok(CLIPPY.to_string()), |p| read(&p))?),
        extra: if extra.exists() {
            Extra::parse(&read(&extra)?).map_err(|e| format!("{}: {e}", extra.display()))?
        } else {
            Extra::default()
        },
        ..Source::default()
    };
    sources(dir, "src", &mut source)?;
    check(&source)
}

/// The `clippy.toml` that Clippy would use: the nearest, in `dir` or above it.
fn clippy_toml(dir: &Path) -> Result<Option<std::path::PathBuf>, String> {
    let dir = dir
        .canonicalize()
        .map_err(|e| format!("{}: {e}", dir.display()))?;
    Ok(dir
        .ancestors()
        .map(|d| d.join("clippy.toml"))
        .find(|p| p.exists()))
}

/// Reads every `.rs` file under `dir`'s `at`.
fn sources(dir: &Path, at: &str, source: &mut Source) -> Result<(), String> {
    let failed = |e: std::io::Error| format!("{}: {e}", dir.join(at).display());
    for entry in std::fs::read_dir(dir.join(at)).map_err(failed)? {
        let entry = entry.map_err(failed)?;
        let path = format!("{at}/{}", entry.file_name().to_string_lossy());
        if entry.path().is_dir() {
            sources(dir, &path, source)?;
        } else if path.ends_with(".rs") {
            let text = std::fs::read_to_string(entry.path()).map_err(|e| format!("{path}: {e}"))?;
            source.files.insert(path, text);
        }
    }
    Ok(())
}
