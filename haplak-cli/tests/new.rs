//! `haplak new`: the app it writes is the starter, renamed, depending on the haplak asked
//! for; and it changes nothing where the directory exists.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

fn haplak(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_haplak"))
        .args(args)
        .output()
        .expect("the creator runs")
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("haplak-cli-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn every_file(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        if entry.path().is_dir() {
            every_file(&entry.path(), out)
        } else {
            out.push(entry.path())
        }
    }
}

#[test]
fn a_new_app_is_the_starter_renamed() {
    let dir = scratch("new");
    let framework = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../haplak")
        .canonicalize()
        .unwrap();
    let out = haplak(&[
        "new",
        "tea-shop",
        "--starter",
        "minimal",
        "--no-git",
        "--dir",
        dir.to_str().unwrap(),
        "--path",
        framework.to_str().unwrap(),
    ]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains("./run.sh"));

    let mut files = Vec::new();
    every_file(&dir, &mut files);
    assert_eq!(files.len(), 16, "{files:?}");
    for file in &files {
        let text = std::fs::read_to_string(file).unwrap();
        for old in ["haplak-starter", "haplak_starter", "Haplak Starter"] {
            assert!(!text.contains(old), "{} still says {old}", file.display());
        }
    }
    let manifest = std::fs::read_to_string(dir.join("Cargo.toml")).unwrap();
    assert!(manifest.contains("name = \"tea-shop\""), "{manifest}");
    assert!(
        manifest.contains(&format!(
            "haplak = {{ path = {:?}, default-features = false, features = [\"mimalloc\"] }}",
            framework.display().to_string()
        )),
        "{manifest}"
    );
    assert!(
        std::fs::read_to_string(dir.join("src/main.rs"))
            .unwrap()
            .contains("tea_shop::app()")
    );
    assert!(
        std::fs::read_to_string(dir.join("run.sh"))
            .unwrap()
            .contains("\nAPP=tea-shop\n")
    );
    assert!(
        std::fs::read_to_string(dir.join("locales/en-GB/app.ftl"))
            .unwrap()
            .contains("app-name = Tea Shop\n")
    );
    assert_ne!(
        std::fs::metadata(dir.join("run.sh"))
            .unwrap()
            .permissions()
            .mode()
            & 0o111,
        0,
        "run.sh is executable"
    );

    // Again: the directory exists, so nothing changes.
    let out = haplak(&[
        "new",
        "tea-shop",
        "--no-git",
        "--dir",
        dir.to_str().unwrap(),
    ]);
    assert!(
        !out.status.success() && String::from_utf8_lossy(&out.stderr).contains("exists already")
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_released_app_depends_on_the_haplak_its_starter_is_written_for() {
    let dir = scratch("released");
    let out = haplak(&["new", "shop", "--no-git", "--dir", dir.to_str().unwrap()]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let manifest = std::fs::read_to_string(dir.join("Cargo.toml")).unwrap();
    // The workspace's haplak, which the starter is built and tested against. The creator
    // always has the same version, so that `haplak --version` says which haplak it's for.
    let framework = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../haplak/Cargo.toml"),
    )
    .unwrap();
    let version = framework
        .lines()
        .find_map(|l| l.strip_prefix("version = \""))
        .and_then(|v| v.strip_suffix('"'))
        .unwrap();
    assert_eq!(
        env!("CARGO_PKG_VERSION"),
        version,
        "haplak-cli and haplak must have the same version: raise the two together"
    );
    let out = haplak(&["--version"]);
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        format!("haplak {version}")
    );
    assert!(
        manifest.contains(&format!(
            "haplak = {{ version = \"{version}\", default-features = false, features = [\"mimalloc\"] }}"
        )),
        "{manifest}"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn bad_names_and_starters_are_refused() {
    let out = haplak(&["new", "Shop"]);
    assert!(!out.status.success() && String::from_utf8_lossy(&out.stderr).contains("lower-case"));
    let dir = scratch("nostarter");
    let out = haplak(&[
        "new",
        "shop",
        "--starter",
        "huge",
        "--dir",
        dir.to_str().unwrap(),
    ]);
    assert!(
        !out.status.success()
            && String::from_utf8_lossy(&out.stderr).contains("no starter called \"huge\""),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!dir.exists());
}
