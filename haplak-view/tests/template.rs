//! #[derive(Template)] on real template files (templates/tests/).

use haplak_view::pure::client::ClientTree;
use haplak_view::pure::rendered::diff;
use haplak_view::{Flash, Form, Forms, Lang, Message, Params, RenderContext, Rendered, Template};

#[derive(Template)]
#[template("tests/badge.heex")]
struct Badge {
    count: u32,
}

struct Item {
    id: u32,
    name: String,
    shown: bool,
    class: Option<&'static str>,
    count: u32,
}

#[derive(Template)]
#[template("tests/list.heex")]
struct List {
    title: String,
    items: Vec<Item>,
    query: String,
    busy: bool,
}

#[derive(Template)]
#[template(path = "tests/card.heex")]
struct Card<'a> {
    heading: &'a str,
    inner: Rendered,
}

#[derive(Template)]
#[template("tests/uses_card.heex")]
struct UsesCard {
    body: String,
}

fn item(id: u32, name: &str, count: u32) -> Item {
    Item { id, name: name.to_string(), shown: true, class: None, count }
}

#[test]
fn templates_render_to_html_with_values_escaped() {
    let mut items = vec![item(1, "apple <green>", 3), item(2, "hidden", 0)];
    items[0].class = Some("fruit");
    items[1].shown = false;
    let html = List { title: "Fruit & veg".into(), items, query: "a\"b".into(), busy: true }.render(&RenderContext::new(&Lang::default())).to_html();
    assert_eq!(
        html,
        "<h1 class=\"title\">Fruit &amp; veg</h1>\n<ul>\n<li class=\"fruit\">apple &lt;green&gt;: <span class=\"badge\">3</span></li>\n</ul>\n\n\
         <input name=\"q\" value=\"a&quot;b\" disabled>\n\
         <a href=\"/items/Fruit &amp; veg\" data-phx-link=\"redirect\" data-phx-link-state=\"push\" class=\"more\" title=\"Fruit &amp; veg\">More & more</a>\n\
         <style>p { color: red }</style>"
    );
    let empty = List { title: "x".into(), items: vec![], query: String::new(), busy: false }.render(&RenderContext::new(&Lang::default())).to_html();
    assert!(empty.contains("<p>Nothing yet.</p>") && empty.contains("<input name=\"q\" value=\"\">"), "{empty}");
}

#[derive(Template)]
#[template("tests/links.heex")]
struct Links {
    quietly: bool,
}

#[test]
fn links_can_replace_where_they_are_in_the_browser_s_history() {
    let html = |quietly| Links { quietly }.render(&RenderContext::new(&Lang::default())).to_html();
    let a = r#"<a href="/a" data-phx-link="redirect" data-phx-link-state="replace">A</a>"#;
    assert_eq!(html(true), format!(r#"{a} <a href="/b" data-phx-link="patch" data-phx-link-state="replace" class="b">B</a>"#));
    assert_eq!(html(false), format!(r#"{a} <a href="/b" data-phx-link="patch" data-phx-link-state="push" class="b">B</a>"#));
}

#[test]
fn components_take_fields_and_an_inner_block() {
    assert_eq!(UsesCard { body: "<b>".into() }.render(&RenderContext::new(&Lang::default())).to_html(), "<section><h2>Hello</h2><p>&lt;b&gt;</p></section>");
}

#[test]
fn renders_of_the_same_template_diff_to_what_changed() {
    let a = List { title: "F".into(), items: vec![item(1, "apple", 1), item(2, "banana", 2)], query: String::new(), busy: false };
    let b = List { title: "F".into(), items: vec![item(2, "banana", 5), item(3, "cherry", 0)], query: String::new(), busy: false };
    let (ra, rb) = (a.render(&RenderContext::new(&Lang::default())), b.render(&RenderContext::new(&Lang::default())));
    let d = diff(&ra, &rb).expect("a change");
    // The page's statics are not resent; banana is sent as moved (from 1 to
    // 0) with its new count, and cherry whole.
    let s = d.to_string();
    assert!(!s.contains("<h1"), "the page's statics are not resent: {s}");
    assert!(s.contains("[1,"), "banana moved with a diff: {s}");
    let mut client = ClientTree::new(ra.to_json());
    client.merge(d);
    assert_eq!(client.to_html(), rb.to_html());
    assert_eq!(diff(&rb, &b.render(&RenderContext::new(&Lang::default()))), None, "nothing changed");
}

#[derive(Template)]
#[template("tests/forms.heex")]
struct FormsPage<'a> {
    flash: &'a Flash,
    kinds: Vec<(&'static str, &'static str)>,
    forms: &'a Forms,
}

#[test]
fn built_in_form_components_and_let() {
    let mut forms = Forms::new();
    let f = forms.get_mut("withdraw");
    f.update(&Params::from_urlencoded("amount=x&memo=hi"), true);
    f.set_error("amount", Message::new("not an amount"));
    f.set_problem(Message::new("refused"));
    let mut flash = Flash::new();
    flash.put("error", Message::new("Try again"));
    let kinds = vec![("deposit", "Paid in, £"), ("withdraw", "Paid out, £")];
    let html = FormsPage { flash: &flash, kinds, forms: &forms }.render(&RenderContext::new(&Lang::default())).to_html();
    assert_eq!(
        html,
        "<p class=\"error\" role=\"alert\" phx-click=\"lv:clear-flash\" phx-value-key=\"error\">Try again</p>\n\
         <form phx-submit=\"save\">\n  \n  \
         <label>Paid in, £ <input name=\"amount\" value=\"\" required inputmode=\"decimal\" data-kind=\"deposit\"></label>\n  \
         <input name=\"memo\" value=\"\" maxlength=\"200\">\n</form>\
         <form phx-submit=\"save\">\n  <p class=\"error\" role=\"alert\">refused</p>\n  \
         <label>Paid out, £ <input name=\"amount\" value=\"x\" required inputmode=\"decimal\" data-kind=\"withdraw\"></label>\
         <span class=\"field-error\">not an amount</span>\n  \
         <input name=\"memo\" value=\"hi\" maxlength=\"200\">\n</form>\n\
         <p>2 forms</p>"
    );
}

#[derive(Template)]
#[template("tests/posts.heex")]
struct Posts<'a> {
    save: String,
    id: Option<&'a str>,
    fixed: bool,
    form: &'a Form,
}

#[test]
fn a_form_with_an_action_posts_the_pages_token() {
    let (lang, form) = (Lang::default(), Form::with(&[("name", "Ann")]));
    let cx = RenderContext::new(&lang).with_csrf_token("tok");
    let page = |save: &str, fixed| Posts { save: save.into(), id: Some("a"), fixed, form: &form }.render(&cx).to_html();
    let rest = "<form method=\"get\" action=\"/search\"><input name=\"q\"></form>\n<form phx-submit=\"save\"><input name=\"name\" value=\"Ann\"></form>";
    assert_eq!(
        page("/save?a&b", true),
        format!(
            "<form method=\"post\" action=\"/save?a&amp;b\" class=\"card\" phx-change=\"validate\" id=\"a\"><input type=\"hidden\" name=\"_csrf_token\" value=\"tok\"><button>Save</button></form>\n\
             <form method=\"post\" action=\"/fixed\" enctype=\"multipart/form-data\"><input type=\"hidden\" name=\"_csrf_token\" value=\"tok\">a</form>\n{rest}"
        )
    );
    let elsewhere = page("https://pay.example/", false);
    assert!(elsewhere.contains("action=\"https://pay.example/\"") && !elsewhere.contains("tok"), "another site isn't given it: {elsewhere}");

    // A later render sends only what changed, not the token again.
    let renamed = |id| Posts { save: "/save".into(), id: Some(id), fixed: true, form: &form }.render(&cx);
    let sent = diff(&renamed("a"), &renamed("b")).unwrap().to_string();
    assert!(sent.contains('b') && !sent.contains("tok"), "{sent}");
}

fn parse_count(s: &str) -> Result<u32, Message> {
    s.trim().parse().map_err(|_| Message::new("not-a-number").arg("typed", s.trim()))
}

fn check_name(s: &str) -> Result<(), Message> {
    if s.len() < 3 { Err(Message::new("name-too-short")) } else { Ok(()) }
}

#[derive(haplak_view::FormData, Debug, PartialEq)]
struct Signup {
    #[form(check = check_name)]
    name: String,
    #[form(parse = parse_count)]
    count: u32,
    #[form(raw)]
    password: String,
    #[form(name = "note-text")]
    note: String,
}

#[test]
fn form_data_reads_a_form_and_sets_its_errors() {
    let mut f = haplak_view::Form::new();
    f.update(&Params::from_urlencoded("name=+Al+&count=x&password=+p+&note-text=hi"), true);
    assert_eq!(Signup::from_form(&mut f, &Lang::default()), None);
    assert_eq!(f.error("name"), Some(&Message::new("name-too-short")));
    assert_eq!(f.error("count"), Some(&Message::new("not-a-number").arg("typed", "x")));
    f.update(&Params::from_urlencoded("name=+Alice+&count=+3&password=+p+&note-text=+hi+"), true);
    let s = Signup::from_form(&mut f, &Lang::default()).unwrap();
    assert_eq!(s, Signup { name: "Alice".into(), count: 3, password: " p ".into(), note: "hi".into() });
    assert!(!f.has_errors());
}

#[derive(Template)]
#[template("tests/translated.heex")]
struct Translated {
    amount: haplak_view::Money,
    when: jiff::Timestamp,
    count: u64,
}

#[test]
fn templates_render_in_the_viewers_language_and_zone() {
    let i18n = haplak_view::I18n::with_numbering(&[haplak_view::CATALOGUE], "en-GB", &[("ar", "arab")]).unwrap();
    let page = Translated { amount: haplak_view::Money::gbp(123_456), when: "2026-11-27T23:30:00Z".parse().unwrap(), count: 1500 };
    let en = page.render(&RenderContext::new(&i18n.lang("en-GB", haplak_view::TimeZone::UTC))).to_html();
    assert_eq!(en, "<p>ready: £1,234.56, 27 Nov 2026, 23:30:00, 1,500</p>\n<p title=\"1,500 kB\">stored</p>");
    let paris = haplak_view::TimeZone::get("Europe/Paris").unwrap();
    let fr = page.render(&RenderContext::new(&i18n.lang("fr", paris))).to_html();
    assert!(fr.starts_with("<p>prêt: 1\u{202f}234,56 £, 28 nov. 2026, 00:30:00"), "{fr}");
    let ar = page.render(&RenderContext::new(&i18n.lang("ar", haplak_view::TimeZone::UTC))).to_html();
    assert!(ar.contains("١٬٥٠٠") && ar.contains("تم الحفظ"), "{ar}");
    // msg! checks the key and its arguments at build time.
    assert_eq!(haplak_view::msg!("view-size-mb", n = 3u64), haplak_view::Message::new("view-size-mb").arg("n", 3u64));
}

#[derive(Template)]
#[template("tests/owned_args.heex")]
struct OwnedArgs {
    sign: String,
    amount: &'static str,
}

/// A field given to a message whole (`n = @field`) needn't be `Copy`: rendering borrows the
/// template, so it's cloned.
#[test]
fn fields_that_are_not_copy_can_be_message_arguments() {
    let i18n = haplak_view::I18n::builtin();
    let page = OwnedArgs { sign: "-".into(), amount: "4.20" };
    assert_eq!(page.render(&RenderContext::new(&i18n.lang("en-GB", haplak_view::TimeZone::UTC))).to_html(), "<p>-£4.20</p>");
    assert_eq!(page.sign, "-", "still the template's");
}

#[derive(Template)]
#[template("tests/animated.heex")]
struct HomePage {
    items: Vec<Item>,
    busy: bool,
}

#[test]
fn animate_and_highlight_write_ids_from_the_keys_and_say_what_each_element_does() {
    let page = HomePage { items: vec![item(7, "Earl Grey", 3)], busy: true };
    let remove = haplak_view::js::dispatch("haplak:remove", haplak_view::js::this()).to_string();
    // The builder's command, but that the client waits for the row to go.
    let remove = remove.replace("{\"event\":\"haplak:remove\"}", "{\"event\":\"haplak:remove\",\"blocking\":true}");
    let goes = |kind: &str| format!("data-haplak-animate=\"{kind}\" phx-remove='{remove}'");
    let (row, both) = (goes("row"), goes("both"));
    assert_eq!(
        page.render(&RenderContext::new(&Lang::default())).to_html(),
        format!(
            "<ul>\n<li id=\"home-page-1-Earl_20_Grey\" {row} data-haplak-highlight=\"row\">Earl Grey: <b data-haplak-highlight=\"value\">3</b></li>\n</ul>\n\
             <p id=\"home-page-2\" {both} data-haplak-highlight=\"both\" class=\"busy\">busy</p>\n\
             <ol><li {row} id=\"own-7\">7</li></ol>\n\
             <div id=\"home-page-3-7\" {row}><i {both} id=\"i-7\">shown</i></div>\n\
             <p id=\"home-page-4-7\" data-haplak-highlight=\"row\">7</p>\n\
             <p id=\"home-page-5\" data-haplak-highlight=\"both\" phx-remove=\"[]\">busy</p>"
        )
    );
}

#[test]
fn an_animated_row_that_moves_is_sent_as_its_old_place() {
    let page = |names: &[(u32, &str)]| HomePage { items: names.iter().map(|(id, n)| item(*id, n, 1)).collect(), busy: false }.render(&RenderContext::new(&Lang::default()));
    let (old, new) = (page(&[(1, "a"), (2, "b")]), page(&[(3, "new"), (1, "a"), (2, "b")]));
    let sent = diff(&old, &new).unwrap().to_string();
    assert!(sent.contains("\"1\":0,\"2\":1"), "a and b are sent as where they were: {sent}");
    assert_eq!(sent.matches("haplak:remove").count(), 1, "what's fixed is sent only for the new entry's own <i>: {sent}");
    let mut client = ClientTree::new(old.to_json());
    client.merge(diff(&old, &new).unwrap());
    assert_eq!(client.to_html(), new.to_html());
}
