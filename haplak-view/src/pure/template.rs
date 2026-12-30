//! Templates and function components.  `#[derive(Template)]` (from
//! haplak_view_macros) implements [`Template`] from a HEEx-like file; a
//! component is any `Template`, used as `<.name field={value}>inner</.name>`.
//!
//! The built-in components, which the template macro knows by name (as
//! Phoenix's `core_components.ex` provides them):
//!
//! - `<.navigate to="/x">` and `<.patch to="?p=2">`: live links.  With
//!   `replace`, the new URL takes the place of the current one in the browser's
//!   history.  Other attributes (`class="logo"`, say) go on the `<a>`.
//! - `<.form action={paths::login()}>`: a form that posts to a plain HTTP route,
//!   with its CSRF token.  Other attributes go on the `<form>`.
//! - `<.input form={f} name="amount" label="Amount, £" required/>`: a
//!   labelled input with the form's value and the field's error.  Other
//!   attributes go on the `<input>`.
//! - `<.form_problem form={f}/>`: the problem with the whole form.
//! - `<.inputs_for :let={line} form={f} name="lines">`: its block for each of a form's
//!   [items](Form::items), whose inputs are `<.input form={line} name="quantity"/>`.
//! - `<.async_result :let={dns} value={@dns}>`: its block once an
//!   [`AsyncResult`](crate::AsyncResult) has loaded, `<:loading>` until then, and
//!   `<:failed :let={why}>` if it couldn't be (the message, unless this says otherwise).
//! - `<.live_component kind={QuickView} id="quick" assigns={@chosen}/>`: a stateful component
//!   (see [`LiveComponent`](crate::LiveComponent)).
//! - `<.focus_wrap id="dialog-box">`: keeps the Tab key within its block, for a dialog.
//! - `<.portal id="menu-portal" target="body">`: puts its block
//!   elsewhere in the page, out of the way of the styles of where it's written.
//! - `<.flash_group flash={@flash}/>`: the flash messages, which clear when
//!   clicked.
//! - `<.live_file_input upload={&@photo}/>` and `<.live_img_preview entry={e}/>`:
//!   an upload's file input, and a preview of a chosen image (see
//!   [`crate::upload`]).

use super::flash::Flash;
use super::form::Form;
use super::html::escape;
use super::i18n::Lang;
use super::js::Myself;
use haplak_message::Message;
use haplak_view_macros::Component;
use super::html::Attrs;
use super::rendered::{Dynamic, Rendered, Statics};

pub trait Template {
    /// A live view calls it through its context: `ctx.render(self)`.
    fn render(&self, cx: &RenderContext) -> Rendered;
}

/// What every template, and each component in it, is rendered with: the
/// viewer's locale and time zone, and the page's CSRF token (for
/// `<.form>`).
#[derive(Debug, Clone, Copy)]
pub struct RenderContext<'a> {
    lang: &'a Lang,
    csrf_token: &'a str,
    component: Option<u64>,
}

impl<'a> RenderContext<'a> {
    /// With no CSRF token, for a template rendered outside a page (in an
    /// email, or a test): a route refuses what its `<.form>`s post.
    pub fn new(lang: &'a Lang) -> Self {
        RenderContext { lang, csrf_token: "", component: None }
    }

    pub fn with_csrf_token(self, csrf_token: &'a str) -> Self {
        RenderContext { csrf_token, ..self }
    }

    /// As it is within a stateful component, by its number.
    pub(crate) fn within(self, component: Option<u64>) -> Self {
        RenderContext { component, ..self }
    }

    /// The stateful component whose template this is in: what `phx-target={@myself}` has its
    /// events sent to. (In a page's own template, that's the page.)
    pub fn myself(&self) -> Myself {
        Myself(self.component)
    }

    pub fn lang(&self) -> &'a Lang {
        self.lang
    }

    pub fn csrf_token(&self) -> &'a str {
        self.csrf_token
    }
}

/// A plain-text template (`#[derive(TextTemplate)]` with
/// `#[text_template("mail/reset.txt")]`): the text of an email, say, which
/// nothing escapes.  `{expr}` and `{t("key", ...)}` work as in HEEx-like
/// templates; there are no tags, so every `{` starts an expression.
pub trait TextTemplate {
    fn render_text(&self, lang: &Lang) -> String;
}

/// `<.navigate to="/accounts">Accounts</.navigate>`: a link that navigates
/// to another live view over the same socket (HEEx's `<.link navigate>`).
/// Across `live_session`s, or without a connection, it is a plain link.
/// `attrs` holds the other attributes, for the `<a>`.
pub struct Navigate<'a> {
    pub to: &'a str,
    /// Whether the page takes the place of this one in the browser's history.
    pub replace: bool,
    pub attrs: Rendered,
    pub inner: Rendered,
}

impl Template for Navigate<'_> {
    fn render(&self, _: &RenderContext) -> Rendered {
        const PUSH: &[&str] = &["<a href=\"", "\" data-phx-link=\"redirect\" data-phx-link-state=\"push\"", ">", "</a>"];
        const REPLACE: &[&str] = &["<a href=\"", "\" data-phx-link=\"redirect\" data-phx-link-state=\"replace\"", ">", "</a>"];
        link(if self.replace { REPLACE } else { PUSH }, self.to, &self.attrs, &self.inner)
    }
}

/// `<.patch to="?page=2">Next</.patch>`: a link that changes the URL of the
/// current live view, which sees it in `handle_params` (HEEx's
/// `<.link patch>`).  It may lead to another of the view's routes; to any
/// other view, it navigates.  `attrs` holds the other attributes, for the `<a>`.
pub struct Patch<'a> {
    pub to: &'a str,
    /// Whether the URL takes the place of the current one in the browser's history.
    pub replace: bool,
    pub attrs: Rendered,
    pub inner: Rendered,
}

impl Template for Patch<'_> {
    fn render(&self, _: &RenderContext) -> Rendered {
        const PUSH: &[&str] = &["<a href=\"", "\" data-phx-link=\"patch\" data-phx-link-state=\"push\"", ">", "</a>"];
        const REPLACE: &[&str] = &["<a href=\"", "\" data-phx-link=\"patch\" data-phx-link-state=\"replace\"", ">", "</a>"];
        link(if self.replace { REPLACE } else { PUSH }, self.to, &self.attrs, &self.inner)
    }
}

/// A live link, whose statics say how the client follows it.
fn link(statics: Statics, to: &str, attrs: &Rendered, inner: &Rendered) -> Rendered {
    Rendered::new(statics, vec![Dynamic::Text(escape(to)), Dynamic::Nested(attrs.clone()), Dynamic::Nested(inner.clone())])
}

/// `<.form action={paths::login()}>...</.form>`: a form that posts to a
/// plain HTTP route, carrying the page's CSRF token as its hidden
/// `_csrf_token` field, which the route checks with `csrf_valid`.  Without an `action` (a form only for
/// `phx-submit`), or with another `method`, it's a plain `<form>`.
/// `attrs` holds the other attributes.
pub struct FormElement {
    /// Where it posts to.
    pub action: Option<String>,
    pub attrs: Rendered,
    pub inner: Rendered,
}

impl Template for FormElement {
    fn render(&self, cx: &RenderContext) -> Rendered {
        const PLAIN: &[&str] = &["<form", ">", "</form>"];
        const POST: &[&str] = &["<form method=\"post\" action=\"", "\"", ">", "</form>"];
        const WITH_TOKEN: &[&str] = &["<form method=\"post\" action=\"", "\"", "><input type=\"hidden\" name=\"_csrf_token\" value=\"", "\">", "</form>"];
        let (attrs, inner) = (Dynamic::Nested(self.attrs.clone()), Dynamic::Nested(self.inner.clone()));
        let Some(action) = &self.action else { return Rendered::new(PLAIN, vec![attrs, inner]) };
        let to = Dynamic::Text(escape(action));
        if ours(action) {
            Rendered::new(WITH_TOKEN, vec![to, attrs, Dynamic::Text(escape(cx.csrf_token())), inner])
        } else {
            Rendered::new(POST, vec![to, attrs, inner])
        }
    }
}

/// Whether a form's action is surely on this site: the token isn't tied to
/// a visitor, so another site given one (a payment provider's, say) could
/// forge forms with it.  Browsers take `//host` and `/\host` for other
/// sites, and drop tabs and newlines first.
fn ours(action: &str) -> bool {
    let path = action.split(['/', '?', '#']).next().unwrap_or("");
    !path.contains(':') && !action.starts_with("//") && !action.contains(|c: char| c == '\\' || c.is_control()) && action.trim() == action
}

fn nothing() -> Dynamic {
    Dynamic::Text(String::new())
}

/// `<.input form={f} name="amount" label="Amount, £" required/>`: the
/// label, the input with the form's value, and the field's error once the
/// user has touched it.  `attrs` holds the other attributes, for the
/// `<input>`; without a label, the input stands alone.
pub struct Input<'a> {
    pub form: &'a Form,
    pub name: &'a str,
    pub label: Option<&'a str>,
    pub attrs: Rendered,
}

impl Template for Input<'_> {
    fn render(&self, cx: &RenderContext) -> Rendered {
        const S: &[&str] = &["", "<input name=\"", "\" value=\"", "\"", ">", "", ""];
        const LABEL: &[&str] = &["<label>", " "];
        const CLOSE: &[&str] = &["</label>"];
        const ERROR: &[&str] = &["<span class=\"field-error\">", "</span>"];
        let label = self.label.map_or_else(nothing, |l| Dynamic::Nested(Rendered::new(LABEL, vec![Dynamic::Text(escape(l))])));
        let close = if self.label.is_some() { Dynamic::Nested(Rendered::fixed(CLOSE)) } else { nothing() };
        let error = self.form.error(self.name).map_or_else(nothing, |e| Dynamic::Nested(Rendered::new(ERROR, vec![Dynamic::Text(escape(&cx.lang().t(e)))])));
        Rendered::new(
            S,
            vec![
                label,
                Dynamic::Text(escape(&self.form.input_name(self.name))),
                Dynamic::Text(escape(self.form.value(self.name))),
                Dynamic::Nested(self.attrs.clone()),
                close,
                error,
            ],
        )
    }
}

/// `<.form_problem form={f}/>`: the problem with the whole form, if any.
#[derive(Component)]
pub struct FormProblem<'a> {
    pub form: &'a Form,
}

impl Template for FormProblem<'_> {
    fn render(&self, cx: &RenderContext) -> Rendered {
        const S: &[&str] = &["", ""];
        const P: &[&str] = &["<p class=\"error\" role=\"alert\">", "</p>"];
        let p = self.form.problem().map_or_else(nothing, |m| Dynamic::Nested(Rendered::new(P, vec![Dynamic::Text(escape(&cx.lang().t(m)))])));
        Rendered::new(S, vec![p])
    }
}

/// `<.flash_group flash={@flash}/>`: the `info` and `error` flash, then any of another kind
/// (whose class it is), each cleared when clicked (by the built-in `lv:clear-flash` event).
#[derive(Component)]
pub struct FlashGroup<'a> {
    pub flash: &'a Flash,
}

impl Template for FlashGroup<'_> {
    fn render(&self, cx: &RenderContext) -> Rendered {
        const S: &[&str] = &["", "", "", ""];
        const OTHER: &[&str] = &["<p class=\"", "\" role=\"status\" phx-click=\"lv:clear-flash\" phx-value-key=\"", "\">", "</p>", ""];
        const INFO: &[&str] = &["<p class=\"info\" role=\"status\" phx-click=\"lv:clear-flash\" phx-value-key=\"info\">", "</p>"];
        const ERROR: &[&str] = &["<p class=\"error\" role=\"alert\" phx-click=\"lv:clear-flash\" phx-value-key=\"error\">", "</p>"];
        let one = |statics, m: Option<&Message>| m.map_or_else(nothing, |m| Dynamic::Nested(Rendered::new(statics, vec![Dynamic::Text(escape(&cx.lang().t(m)))])));
        let text = |t: &str| Dynamic::Text(escape(t));
        let others = self.flash.others().rev().fold(nothing(), |after, (kind, m)| Dynamic::Nested(Rendered::new(OTHER, vec![text(kind), text(kind), text(&cx.lang().t(m)), after])));
        Rendered::new(S, vec![one(INFO, self.flash.info()), one(ERROR, self.flash.error()), others])
    }
}

/// `<.focus_wrap id="dialog-box" class="dialog">...</.focus_wrap>`: a `<div>` that keeps the
/// keyboard's focus within it as the user tabs, as a dialog should.
#[derive(Component)]
pub struct FocusWrap<'a> {
    pub id: &'a str,
    pub rest: Attrs,
    pub inner: Rendered,
}

impl Template for FocusWrap<'_> {
    fn render(&self, _: &RenderContext) -> Rendered {
        const S: &[&str] = &[
            "<div id=\"",
            "\" phx-hook=\"Phoenix.FocusWrap\"",
            "><div id=\"",
            "-start\" tabindex=\"0\" aria-hidden=\"true\"></div>",
            "<div id=\"",
            "-end\" tabindex=\"0\" aria-hidden=\"true\"></div></div>",
        ];
        let id = || Dynamic::Text(escape(self.id));
        Rendered::new(S, vec![id(), self.rest.to_dynamic(), id(), Dynamic::Nested(self.inner.clone()), id()])
    }
}

/// `<.portal id="menu-portal" target="body">...</.portal>`: its block (in a `<div>` with the id
/// `menu-portal-content`) is moved by the browser into the element that `target` (a CSS selector)
/// matches, where no style of what's around it here (`overflow: hidden`, say) can cut it off. Its
/// events still come here.
#[derive(Component)]
pub struct Portal<'a> {
    pub id: &'a str,
    /// `body`, if not given.
    #[prop(default = "body")]
    pub target: &'a str,
    pub inner: Rendered,
}

impl Template for Portal<'_> {
    fn render(&self, _: &RenderContext) -> Rendered {
        const S: &[&str] = &["<template id=\"", "\" data-phx-portal=\"", "\"><div id=\"", "-content\">", "</div></template>"];
        let id = || Dynamic::Text(escape(self.id));
        Rendered::new(S, vec![id(), Dynamic::Text(escape(self.target)), id(), Dynamic::Nested(self.inner.clone())])
    }
}

/// What `<.async_result>` shows for what couldn't be loaded, without a `<:failed>` slot.
#[doc(hidden)]
pub fn failed(why: &Message, cx: &RenderContext) -> Rendered {
    const S: &[&str] = &["<p class=\"error\" role=\"alert\">", "</p>"];
    Rendered::new(S, vec![Dynamic::Text(escape(&cx.lang().t(why)))])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_carry_the_attributes_the_client_navigates_by() {
        let inner = Rendered::fixed(&["Accounts & more"]);
        let none = Rendered::fixed(&[""]);
        assert_eq!(
            Navigate { to: "/a?x=1&y=2", replace: false, attrs: none.clone(), inner: inner.clone() }.render(&RenderContext::new(&Lang::default())).to_html(),
            r#"<a href="/a?x=1&amp;y=2" data-phx-link="redirect" data-phx-link-state="push">Accounts & more</a>"#
        );
        let class = Rendered::fixed(&[r#" class="logo""#]);
        assert_eq!(
            Patch { to: "?p=2", replace: false, attrs: class, inner: inner.clone() }.render(&RenderContext::new(&Lang::default())).to_html(),
            r#"<a href="?p=2" data-phx-link="patch" data-phx-link-state="push" class="logo">Accounts & more</a>"#
        );
        for (html, link) in [
            (Navigate { to: "/a", replace: true, attrs: none.clone(), inner: inner.clone() }.render(&RenderContext::new(&Lang::default())).to_html(), "redirect"),
            (Patch { to: "/a", replace: true, attrs: none.clone(), inner: inner.clone() }.render(&RenderContext::new(&Lang::default())).to_html(), "patch"),
        ] {
            assert_eq!(html, format!(r#"<a href="/a" data-phx-link="{link}" data-phx-link-state="replace">Accounts & more</a>"#));
        }
    }

    #[test]
    fn a_form_that_posts_to_this_site_carries_the_token() {
        let lang = Lang::default();
        let cx = RenderContext::new(&lang).with_csrf_token("a<b");
        let class = Rendered::fixed(&[r#" class="inline""#]);
        let form = |action: Option<&str>| FormElement { action: action.map(String::from), attrs: class.clone(), inner: Rendered::fixed(&["<button>Go</button>"]) }.render(&cx).to_html();
        assert_eq!(form(None), r#"<form class="inline"><button>Go</button></form>"#);
        assert_eq!(
            form(Some("/a?b&c")),
            r#"<form method="post" action="/a?b&amp;c" class="inline"><input type="hidden" name="_csrf_token" value="a&lt;b"><button>Go</button></form>"#
        );
        for action in ["", "?a=http://b", "save", "/a/b:c", "/a?to=//b"] {
            assert!(form(Some(action)).contains("a&lt;b"), "{action:?} is on this site");
        }
        for action in ["https://pay.example/", "HTTP:pay", "//pay.example/", "/\\pay.example/", "\\\\pay.example", "/\t/pay.example", " //pay.example", "mailto:a@b"] {
            assert_eq!(form(Some(action)).matches("a&lt;b").count(), 0, "{action:?} may not be");
        }
    }

    #[test]
    fn inputs_show_their_value_label_and_error() {
        let mut f = Form::with(&[("amount", "1<2")]);
        let attrs = Rendered::fixed(&[" required inputmode=\"decimal\""]);
        let input = |f: &Form, label| Input { form: f, name: "amount", label, attrs: attrs.clone() }.render(&RenderContext::new(&Lang::default())).to_html();
        assert_eq!(
            input(&f, Some("Amount, £")),
            r#"<label>Amount, £ <input name="amount" value="1&lt;2" required inputmode="decimal"></label>"#
        );
        f.update(&crate::pure::params::Params::from_urlencoded("amount=x"), true);
        f.set_error("amount", Message::new("not an amount"));
        assert_eq!(input(&f, None), r#"<input name="amount" value="x" required inputmode="decimal"><span class="field-error">not an amount</span>"#);
        assert_eq!(FormProblem { form: &f }.render(&RenderContext::new(&Lang::default())).to_html(), "");
        f.set_problem(Message::new("refused"));
        assert_eq!(FormProblem { form: &f }.render(&RenderContext::new(&Lang::default())).to_html(), r#"<p class="error" role="alert">refused</p>"#);
    }

    #[test]
    fn the_flash_group_shows_each_kind() {
        let mut flash = Flash::new();
        assert_eq!(FlashGroup { flash: &flash }.render(&RenderContext::new(&Lang::default())).to_html(), "");
        flash.put("notice", Message::new("Another kind"));
        let other = r#"<p class="notice" role="status" phx-click="lv:clear-flash" phx-value-key="notice">Another kind</p>"#;
        assert_eq!(FlashGroup { flash: &flash }.render(&RenderContext::new(&Lang::default())).to_html(), other);
        flash.clear("notice");
        flash.put("info", Message::new("Saved & done"));
        let html = FlashGroup { flash: &flash }.render(&RenderContext::new(&Lang::default())).to_html();
        assert_eq!(html, r#"<p class="info" role="status" phx-click="lv:clear-flash" phx-value-key="info">Saved &amp; done</p>"#);
    }
}
