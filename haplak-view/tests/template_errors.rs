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

/// Checks a crate whose component `Card` (`title`, an optional `note`, and an inner block) is
/// used as `page` says.
fn card(name: &str, page: &str) -> (Vec<String>, String) {
    check(
        name,
        &[
            ("templates/card.heex", "<h2>{&@title}</h2>{&@note}{&@inner}\n"),
            ("templates/page.heex", page),
            (
                "src/lib.rs",
                "use haplak_view::{Rendered, Template};\n\n\
                 #[derive(Template)]\n#[template(\"card.heex\")]\n\
                 pub struct Card<'a> {\n    title: &'a str,\n    note: Option<&'a str>,\n    inner: Rendered,\n}\n\n\
                 #[derive(Template)]\n#[template(\"page.heex\")]\npub struct Page {}\n",
            ),
        ],
    )
}

#[test]
fn a_component_without_a_field_it_needs_is_told_which() {
    let (errors, full) = card("missing_field", "<p>x</p>\n<.card note=\"n\">in</.card>\n");
    assert_eq!(errors.len(), 1, "{}", errors.join("\n"));
    assert!(errors[0].contains("<.card> needs title={...}"), "{}", errors[0]);
    assert!(full.contains("// templates/page.heex:2:1 <.card>"), "{full}");
}

#[test]
fn a_component_without_its_inner_block_is_told_so() {
    let (errors, _) = card("missing_inner", "<.card title=\"t\"/>\n");
    assert_eq!(errors.len(), 1, "{}", errors.join("\n"));
    assert!(errors[0].contains("<.card> needs an inner block: <.card>...</.card>"), "{}", errors[0]);
}

#[test]
fn an_attribute_a_component_does_not_have_is_shown_at_its_line() {
    let (errors, full) = card("misspelt_attribute", "<.card\n  title=\"t\" noet={\"n\"}>in</.card>\n");
    assert_eq!(errors.len(), 1, "{}", errors.join("\n"));
    assert!(errors[0].contains("`noet`"), "{}", errors[0]);
    assert!(full.contains("// templates/page.heex:2:18 noet={\"n\"}"), "{full}");
    // One that HTML has, or with a dash, needs somewhere to go.
    let (errors, full) = card("no_rest", "<.card title=\"t\" class=\"c\">in</.card>\n");
    assert_eq!(errors.len(), 1, "{}", errors.join("\n"));
    assert!(errors[0].contains("this component has no field for this attribute"), "{}", errors[0]);
    assert!(full.contains("rest: haplak::Attrs"), "{full}");
}

/// Each template has one mistake, so that one crate shows them all.
#[test]
fn what_animate_and_highlight_need_is_said_where_it_is_missing() {
    let cases = [
        ("no_key", "<li :for={n <- &@rows} :animate>{n}</li>", "1:1: :animate on a list needs a :key"),
        ("nested", "<p :for={n <- &@rows} :key={n}>\n  <b :for={m <- &@rows} :key={m} :animate>{m}</b></p>", "2:3: :animate needs an id here"),
        ("nested_if", "<p :for={n <- &@rows} :key={n}><b :if={*n > 1} :animate>{n}</b></p>", "1:32: :animate needs an id here"),
        ("in_slot", "<.list rows={&@rows}><:row :let={n}><b :if={*n > 1} :animate>{n}</b></:row></.list>", "1:37: :animate needs an id here"),
        ("on_slot", "<.list rows={&@rows}><:row :let={n} :animate>{n}</:row></.list>", "a slot takes :let and :if, not :animate"),
        ("component", "<.list rows={&@rows} :animate/>", "<.list> is a component"),
        ("void", "<input :highlight>", "<input> has none"),
        ("still", "<b :animate>b</b>", "to light this <b> as its text changes, write :highlight"),
        ("still_too", "<b :highlight :animate>b</b>", ":animate opens and folds what comes and goes"),
        ("removes", "<b :if={true} :animate phx-remove=\"x\">b</b>", ":animate writes phx-remove itself"),
        ("value", "<b :animate={true}>b</b>", "`:animate` has no value"),
        ("lit_no_key", "<li :for={n <- &@rows} :highlight>{n}</li>", "1:1: :highlight on a list needs a :key"),
        ("lit_nested", "<p :for={n <- &@rows} :key={n}><b :if={*n > 1} :highlight>{n}</b></p>", "1:32: :highlight needs an id here"),
        ("lit_on_slot", "<.list rows={&@rows}><:row :let={n} :highlight>{n}</:row></.list>", "a slot takes :let and :if, not :highlight"),
        ("lit_component", "<.list rows={&@rows} :highlight/>", ":highlight goes on an element, and <.list> is a component"),
        ("lit_value", "<b :highlight=\"yes\">b</b>", "`:highlight` has no value"),
    ];
    let mut files: Vec<(String, String)> = cases.iter().map(|(name, t, _)| (format!("templates/{name}.heex"), format!("{t}\n"))).collect();
    files.push(("templates/list.heex".into(), "<p :for={r <- @rows}><i :for={row <- &@row}>{row.render(r)}</i></p>\n".into()));
    let mut lib = "use haplak_view::{Slot, Template};\n\n#[derive(Template)]\n#[template(\"list.heex\")]\npub struct List<'a> {\n    rows: &'a [u32],\n    row: Vec<Slot<'a, u32>>,\n}\n".to_string();
    for (i, (name, _, _)) in cases.iter().enumerate() {
        lib.push_str(&format!("\n#[derive(Template)]\n#[template(\"{name}.heex\")]\npub struct T{i} {{\n    pub rows: Vec<u32>,\n}}\n"));
    }
    files.push(("src/lib.rs".into(), lib));
    let files: Vec<(&str, &str)> = files.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
    let (errors, _) = check("animate", &files);
    for (name, _, wanted) in cases {
        let found: Vec<_> = errors.iter().filter(|e| e.contains(&format!("templates/{name}.heex:"))).collect();
        assert!(found.len() == 1 && found[0].contains(wanted), "{name}: {found:#?}\nof {errors:#?}");
    }
}
