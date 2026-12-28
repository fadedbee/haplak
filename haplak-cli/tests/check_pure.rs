//! `haplak check-pure`, on a new app: it passes; a path out of `pure` fails it; and a pure file
//! left outside is only a hint.

use std::path::Path;
use std::process::{Command, Output};

fn haplak(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_haplak"))
        .args(args)
        .output()
        .expect("haplak runs")
}

/// The exit status, what was printed, and the errors.
fn check(dir: &Path) -> (bool, String, String) {
    let out = haplak(&["check-pure", dir.to_str().unwrap()]);
    let text = |bytes| String::from_utf8(bytes).unwrap();
    (out.status.success(), text(out.stdout), text(out.stderr))
}

#[test]
fn a_new_app_passes_until_its_pure_code_names_the_rest() {
    let dir = std::env::temp_dir().join(format!("haplak-cli-pure-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        haplak(&["new", "shop", "--no-git", "--dir", dir.to_str().unwrap()])
            .status
            .success()
    );
    assert_eq!(check(&dir), (true, String::new(), String::new()));

    // A pure file outside is a hint, and passes.
    std::fs::write(
        dir.join("src/price.rs"),
        "pub fn vat(pence: u64) -> u64 { pence / 5 }\n",
    )
    .unwrap();
    let hint = "hint: src/price.rs uses nothing impure: it could move to src/pure/\n";
    assert_eq!(check(&dir), (true, hint.into(), String::new()));
    std::fs::write(
        dir.join("pure.json"),
        r#"{ "outside": { "src/price.rs": "a test" } }"#,
    )
    .unwrap();
    assert_eq!(check(&dir), (true, String::new(), String::new()));

    // A path out of `pure` fails.
    std::fs::write(
        dir.join("src/pure/tea.rs"),
        "pub fn page() { crate::pages::home(); }\n",
    )
    .unwrap();
    let (passed, _, errors) = check(&dir);
    assert!(!passed);
    assert!(
        errors.contains("error: src/pure/tea.rs:1: names crate::pages::home, which isn't in pure"),
        "{errors}"
    );

    // So does a pure.json with no reasons, and a directory with no app.
    std::fs::write(dir.join("pure.json"), r#"{ "allow": { "x": "" } }"#).unwrap();
    assert!(check(&dir).2.contains("needs a reason"));
    assert!(check(&dir.join("src")).2.contains("no Cargo.toml"));
    std::fs::remove_dir_all(&dir).unwrap();
}
