//! Embeds every file under `embedded/` (which `pack.sh` fills from `starters/`) in the
//! binary, as `FILES` in `$OUT_DIR/embedded.rs`.

use std::os::unix::fs::PermissionsExt;
use std::path::Path;

fn main() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("embedded");
    println!("cargo::rerun-if-changed={}", root.display());
    let mut files = Vec::new();
    walk(&root, &mut files);
    files.sort();
    let mut out = String::from(
        "/// Every embedded file: (its path under `embedded/`, its bytes, whether it is executable).\npub static FILES: &[(&str, &[u8], bool)] = &[\n",
    );
    for path in files {
        let rel = path
            .strip_prefix(&root)
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let executable = std::fs::metadata(&path).unwrap().permissions().mode() & 0o111 != 0;
        out += &format!(
            "    ({rel:?}, include_bytes!({:?}), {executable}),\n",
            path.display().to_string()
        );
    }
    out += "];\n";
    std::fs::write(
        Path::new(&std::env::var("OUT_DIR").unwrap()).join("embedded.rs"),
        out,
    )
    .unwrap();
}

fn walk(dir: &Path, files: &mut Vec<std::path::PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        println!("cargo::rerun-if-changed={}", path.display());
        if path.is_dir() {
            walk(&path, files);
        } else {
            files.push(path);
        }
    }
}
