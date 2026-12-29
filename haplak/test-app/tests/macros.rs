//! Every macro, used from a crate that depends on haplak alone.

use haplak::prelude::*;
use haplak::view::{Form, I18n, Lang, Params, RenderContext};
use haplak_test_app::*;

#[test]
fn the_model_is_a_model() {
    assert_eq!(<Product as Model>::TABLE_ID, 1);
    assert_eq!(<Product as Model>::VERSION, 1);
    let p = Product { code: "tea".into(), name: "Teapot".into(), price_pence: 1200 };
    assert_eq!(p.primary_key(), "tea");
    assert_eq!(ProductIndex::name.name(), "name");
    let fields: Vec<_> = Product::fields().fields.into_iter().map(|f| f.name).collect();
    assert_eq!(fields, ["code", "name", "price_pence"]);
}

#[test]
fn templates_render_through_the_catalogue() {
    let i18n = I18n::new(&[haplak::view::CATALOGUE, CATALOGUE], "en-GB").unwrap();
    let lang = i18n.lang("en-GB", haplak::view::TimeZone::UTC);
    let html = ProductPage { name: "Teapot".into(), count: 3 }.render(&RenderContext::new(&lang)).to_html();
    assert!(html.contains("<h1>Teapot</h1>") && html.contains("3 in stock"), "{html}");
    let text = haplak::view::TextTemplate::render_text(&ProductText { name: "Teapot" }, &lang);
    assert_eq!(text.trim(), "The product is Teapot.");
}

#[test]
fn routes_assets_and_forms_work() {
    assert_eq!(paths::PRODUCT, "/products/{code}");
    assert_eq!(paths::product("a b"), "/products/a%20b");
    assert!(stylesheet().starts_with("/assets/app") && stylesheet().ends_with(".css"), "{}", stylesheet());
    let _ = &*ASSETS;
    let mut form = Form::new();
    form.update(&Params::from_urlencoded("name=+"), true);
    assert_eq!(read_form(&mut form), None);
    assert_eq!(form.error("name").map(|m| m.key.as_ref()), Some("test-name-missing"));
    form.update(&Params::from_urlencoded("name=Teapot"), true);
    assert_eq!(read_form(&mut form), Some(NewProduct { name: "Teapot".into() }));
    let _ = Lang::default();
}
