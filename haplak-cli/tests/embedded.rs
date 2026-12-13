//! What the binary embeds (`embedded/`) is what `starters/` holds: run `./pack.sh` after
//! changing a starter.

use std::collections::BTreeMap;
use std::path::Path;

fn files(root: &Path, skip: &[&str]) -> BTreeMap<String, Vec<u8>> {
    fn walk(root: &Path, dir: &Path, skip: &[&str], out: &mut BTreeMap<String, Vec<u8>>) {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            let rel = path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .into_owned();
            if skip.iter().any(|s| {
                rel == *s
                    || rel.ends_with(&format!("/{s}"))
                    || rel.contains(&format!("/{s}/"))
                    || rel.starts_with(&format!("{s}/"))
            }) {
                continue;
            }
            if path.is_dir() {
                walk(root, &path, skip, out);
            } else {
                out.insert(rel, std::fs::read(&path).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, skip, &mut out);
    out
}

#[test]
fn embedded_matches_the_starters() {
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut starters = files(
        &here.join("starters"),
        &[".cargo", "target", ".haplak", "Cargo.lock"],
    );
    starters = starters
        .into_iter()
        .map(|(k, v)| {
            (
                if k.ends_with("/Cargo.toml") {
                    k + ".in"
                } else {
                    k
                },
                v,
            )
        })
        .collect();
    let embedded = files(&here.join("embedded"), &[]);
    let differ: Vec<&String> = starters
        .keys()
        .chain(embedded.keys())
        .filter(|k| starters.get(*k) != embedded.get(*k))
        .collect();
    assert!(
        differ.is_empty(),
        "embedded/ differs from starters/ (run haplak-cli/pack.sh): {differ:?}"
    );
}
