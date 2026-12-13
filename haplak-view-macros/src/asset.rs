//! `assets!()` and `asset!("name")`: the crate's `assets/` directory.
//!
//! Each file is embedded with `include_bytes!`, so editing one rebuilds the
//! crate.  A file added without any source change isn't served until the
//! next build, but nothing can link it before then: `asset!` naming it is
//! itself a change.  Names starting with `.` are left out.

use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// The URL prefix `assets!()` serves under, and `asset!` links to.
pub const PREFIX: &str = "/assets";

/// The crate's `assets/` directory.
pub fn dir() -> Result<PathBuf, String> {
    let root = std::env::var("CARGO_MANIFEST_DIR").map_err(|_| "CARGO_MANIFEST_DIR is not set".to_string())?;
    Ok(Path::new(&root).join("assets"))
}

/// Every file under `dir`, as (`img/logo.png`, its path), sorted.
pub fn files(dir: &Path) -> Result<Vec<(String, PathBuf)>, String> {
    let mut out = Vec::new();
    walk(dir, "", &mut out)?;
    out.sort();
    Ok(out)
}

fn walk(dir: &Path, rel: &str, out: &mut Vec<(String, PathBuf)>) -> Result<(), String> {
    let entries = std::fs::read_dir(dir).map_err(|e| format!("reading {}: {e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| e.to_string())?;
        let name = entry.file_name().into_string().map_err(|n| format!("{n:?} in assets/ isn't UTF-8"))?;
        if name.starts_with('.') {
            continue;
        }
        let path = entry.path();
        let rel = format!("{rel}{name}");
        if path.is_dir() {
            walk(&path, &format!("{rel}/"), out)?;
        } else {
            out.push((rel, path));
        }
    }
    Ok(())
}

/// Checks a name given to `asset!`, and finds its file.
pub fn find(name: &str) -> Result<PathBuf, String> {
    if name.is_empty() || name.starts_with('/') || name.contains('\\') || name.split('/').any(|p| p.is_empty() || p.starts_with('.')) {
        return Err(format!("{name:?} isn't an asset name: give a path in assets/, such as \"app.css\" or \"img/logo.png\""));
    }
    let path = dir()?.join(name);
    if !path.is_file() {
        return Err(format!("assets/{name} doesn't exist"));
    }
    Ok(path)
}

/// Where `name`, with `body`, is served: as haplak-view's
/// `core::asset::fingerprinted`, which this must match.
pub fn href(name: &str, body: &[u8]) -> String {
    let hash: String = Sha256::digest(body)[..6].iter().map(|b| format!("{b:02x}")).collect();
    let (dir, file) = match name.rfind('/') {
        Some(i) => name.split_at(i + 1),
        None => ("", name),
    };
    let named = match file.rfind('.') {
        Some(i) if i > 0 => format!("{dir}{}-{hash}{}", &file[..i], &file[i..]),
        _ => format!("{dir}{file}-{hash}"),
    };
    format!("{PREFIX}/{named}")
}
