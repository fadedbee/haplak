//! Plain-text templates (`#[derive(TextTemplate)]`): nothing escaped,
//! values formatted in the viewer's language.

use haplak_view::{I18n, TextTemplate, TimeZone};

#[derive(TextTemplate)]
#[text_template("tests/welcome.txt")]
struct Welcome<'a> {
    name: &'a str,
    count: u64,
}

#[test]
fn text_templates_escape_nothing_and_speak_the_viewers_language() {
    let w = Welcome { name: "Ann <O'Neil>", count: 12_345 };
    let en = I18n::builtin().lang("en-GB", TimeZone::UTC);
    assert_eq!(
        w.render_text(&en),
        "Hello Ann <O'Neil> & <friends>,\n\nYou have 12,345 \"messages\", Ann <O'Neil>!\nToo many requests: try again in 2 seconds.\n"
    );
    let fr = I18n::builtin().lang("fr", TimeZone::UTC);
    assert!(w.render_text(&fr).contains("Trop de requêtes : réessayez dans 2 secondes."), "{}", w.render_text(&fr));
}

#[test]
fn unescape_undoes_escape() {
    for s in ["", "plain", "a & b < c > d \" e ' f", "&amp; already", "&#39;&lt;", "& alone &", "&unknown;"] {
        assert_eq!(haplak_view::unescape(&haplak_view::escape(s)), s);
    }
}
