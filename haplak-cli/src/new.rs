//! `haplak new`: a new app, written from an embedded starter.

use crate::core::names::Names;
use crate::core::rename::{Haplak, dependency, rename, starter_names};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

include!(concat!(env!("OUT_DIR"), "/embedded.rs"));

/// The starters embedded in this binary, by name.
pub fn starters() -> Vec<&'static str> {
    let mut names: Vec<&str> = FILES
        .iter()
        .filter_map(|(path, _, _)| path.split('/').next())
        .collect();
    names.dedup();
    names
}

/// Writes the app `app` into `dir` (which mustn't exist) from the starter `starter`, then
/// makes it a git repository unless `git` is false. Returns the files written.
pub fn new(
    app: &Names,
    starter: &str,
    dir: &Path,
    haplak: &Haplak,
    git: bool,
) -> Result<usize, String> {
    let files: Vec<_> = FILES
        .iter()
        .filter_map(|(path, bytes, exe)| {
            path.strip_prefix(&format!("{starter}/"))
                .map(|p| (p, *bytes, *exe))
        })
        .collect();
    if files.is_empty() {
        return Err(format!(
            "there is no starter called {starter:?} (there are: {})",
            starters().join(", ")
        ));
    }
    if dir.exists() {
        return Err(format!("{} exists already: changed nothing", dir.display()));
    }
    let from = starter_names(starter);
    for (path, bytes, executable) in &files {
        let text = std::str::from_utf8(bytes).map_err(|_| format!("{starter}/{path}: not text"))?;
        let (path, text) = match path.strip_suffix(".in") {
            Some(manifest) => (manifest, dependency(&rename(text, &from, app), haplak)),
            None => (*path, rename(text, &from, app)),
        };
        let to = dir.join(path);
        std::fs::create_dir_all(to.parent().expect("a file's directory"))
            .map_err(|e| format!("{}: {e}", to.display()))?;
        std::fs::write(&to, text).map_err(|e| format!("{}: {e}", to.display()))?;
        if *executable {
            std::fs::set_permissions(&to, std::fs::Permissions::from_mode(0o755))
                .map_err(|e| format!("{}: {e}", to.display()))?;
        }
    }
    if git {
        match std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(dir)
            .status()
        {
            Ok(s) if s.success() => {}
            Ok(_) => eprintln!(
                "haplak: git init failed in {}: carrying on without it",
                dir.display()
            ),
            Err(_) => eprintln!("haplak: git isn't installed: carrying on without a repository"),
        }
    }
    Ok(files.len())
}
