//! What a mistake in a template looks like to the person who made it: each test writes a
//! small crate that uses haplak-view, with a template (and messages) containing one mistake,
//! checks it with `cargo check` (the same errors as a build, with no code generated), and
//! checks the errors.
//!
//! The crates are real ones, with `templates/` and `locales/` beside their `Cargo.toml`, since
//! the template macro reads those from the crate's directory. They build into a target
//! directory of their own (`target/template-errors`), since this test's own cargo holds the
//! workspace's; the first check there checks haplak-view's dependencies once.

use std::path::{Path, PathBuf};
use std::process::Command;

/// A crate to check: its name, and its files (path, contents). Returns its errors (a line
/// each), and what rustc printed in full (with the source lines it shows).
fn check(name: &str, files: &[(&str, &str)]) -> (Vec<String>, String) {
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let dir = std::env::temp_dir().join(format!("haplak-template-errors-{}", std::process::id())).join(name);
    let _ = std::fs::remove_dir_all(&dir);
    let manifest = format!(
        "[package]\nname = \"{name}\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n[dependencies]\nhaplak-view = {{ path = {:?} }}\n\n[workspace]\n\n",
        here.display().to_string()
    );
    write(&dir.join("Cargo.toml"), &manifest);
    // The workspace's versions, so nothing new is fetched.
    std::fs::copy(here.join("../Cargo.lock"), dir.join("Cargo.lock")).expect("the workspace's Cargo.lock");
    for (path, contents) in files {
        write(&dir.join(path), contents);
    }
    let run = |format: &str| {
        let out = Command::new(env!("CARGO"))
            .args(["check", "--quiet", "--offline", &format!("--message-format={format}")])
            .current_dir(&dir)
            .env("CARGO_TARGET_DIR", here.join("../target/template-errors"))
            .output()
            .expect("cargo runs");
        assert!(!out.status.success(), "the crate checked clean, but it has a mistake");
        String::from_utf8_lossy(&out.stderr).into_owned()
    };
    let (short, full) = (run("short"), run("human"));
    let _ = std::fs::remove_dir_all(&dir);
    // The errors themselves: cargo's own summary ("could not compile") isn't one.
    let errors = short.lines().filter(|l| l.contains("error") && !l.contains("could not compile") && !l.starts_with("error: aborting")).map(String::from).collect();
    (errors, full)
}

fn write(path: &PathBuf, contents: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, contents).unwrap();
}

const MESSAGES: (&str, &str) = ("locales/en-GB/app.ftl", "app-hello = Hello\n");

#[test]
fn a_misspelt_message_key_is_one_error_naming_the_template_and_key() {
    let (errors, _) = check(
        "misspelt_key",
        &[
            MESSAGES,
            ("templates/home.heex", "<p>{t(\"app-helo\")}</p>\n"),
            (
                "src/lib.rs",
                "use haplak_view::{Lang, RenderContext, Template};\n\n\
                 #[derive(Template)]\n#[template(\"home.heex\")]\npub struct Home {}\n\n\
                 /// A use of `Home` as a template: without the stand-in impl, a second error.\n\
                 pub fn page() -> String {\n    Home {}.render(&RenderContext::new(&Lang::default())).to_html()\n}\n",
            ),
        ],
    );
    assert_eq!(errors.len(), 1, "one error, not a second about the Template trait:\n{}", errors.join("\n"));
    assert!(errors[0].contains("home.heex:1:") && errors[0].contains("no message \"app-helo\""), "{}", errors[0]);
}

#[test]
fn a_misspelt_key_in_a_text_template_is_one_error_too() {
    let (errors, _) = check(
        "misspelt_text_key",
        &[
            MESSAGES,
            ("templates/mail.txt", "{t(\"app-helo\")}\n"),
            (
                "src/lib.rs",
                "use haplak_view::{Lang, TextTemplate};\n\n\
                 #[derive(TextTemplate)]\n#[text_template(\"mail.txt\")]\npub struct Mail {}\n\n\
                 pub fn text() -> String {\n    Mail {}.render_text(&Lang::default())\n}\n",
            ),
        ],
    );
    assert_eq!(errors.len(), 1, "one error, not a second about the TextTemplate trait:\n{}", errors.join("\n"));
    assert!(errors[0].contains("mail.txt:1:") && errors[0].contains("no message \"app-helo\""), "{}", errors[0]);
}

#[test]
fn a_mistake_in_an_expression_is_shown_at_the_templates_line() {
    let (errors, full) = check(
        "misspelt_field",
        &[
            ("templates/price.heex", "<h1>{@name}</h1>\n<p>{@prise_pence}</p>\n"),
            (
                "src/lib.rs",
                "use haplak_view::Template;\n\n\
                 #[derive(Template)]\n#[template(\"price.heex\")]\n\
                 pub struct Price {\n    pub name: String,\n    pub price_pence: u64,\n}\n",
            ),
        ],
    );
    assert_eq!(errors.len(), 1, "{}", errors.join("\n"));
    assert!(errors[0].contains("no field `prise_pence`"), "{}", errors[0]);
    // The line rustc shows names the template's file, line and column, and the expression.
    assert!(full.contains("// templates/price.heex:2:4 {@prise_pence}"), "{full}");
    // And rustc's own suggestion comes with it.
    assert!(full.contains("price_pence"), "{full}");
}

#[test]
fn a_forms_method_is_text() {
    let (errors, _) = check(
        "form_method",
        &[
            ("templates/save.heex", "<.form method={@method} action=\"/save\"></.form>\n"),
            (
                "src/lib.rs",
                "use haplak_view::Template;\n\n\
                 #[derive(Template)]\n#[template(\"save.heex\")]\npub struct Save {\n    pub method: String,\n}\n",
            ),
        ],
    );
    assert_eq!(errors.len(), 1, "{}", errors.join("\n"));
    assert!(errors[0].contains("save.heex:1:") && errors[0].contains("<.form>'s method must be text"), "{}", errors[0]);
}

#[test]
fn a_mistake_in_a_text_templates_expression_is_shown_at_its_line_too() {
    let (errors, full) = check(
        "misspelt_text_field",
        &[
            ("templates/note.txt", "Dear {@nmae},\n"),
            (
                "src/lib.rs",
                "use haplak_view::TextTemplate;\n\n\
                 #[derive(TextTemplate)]\n#[text_template(\"note.txt\")]\n\
                 pub struct Note {\n    pub name: String,\n}\n",
            ),
        ],
    );
    assert_eq!(errors.len(), 1, "{}", errors.join("\n"));
    assert!(full.contains("// templates/note.txt:1:6 {@nmae}"), "{full}");
}
