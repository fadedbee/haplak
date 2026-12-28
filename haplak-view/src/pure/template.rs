//! Templates and function components.  `#[derive(Template)]` (from
//! haplak_view_macros) implements [`Template`] from a HEEx-like file; a
//! component is any `Template`, used as `<.name field={value}>inner</.name>`.
//!
//! The built-in components, which the template macro knows by name (as
//! Phoenix's `core_components.ex` provides them):
//!
//! - `<.navigate to="/x">` and `<.patch to="?p=2">`: live links.  Other
//!   attributes (`class="logo"`, say) go on the `<a>`.
//! - `<.input form={f} name="amount" label="Amount, £" required/>`: a
//!   labelled input with the form's value and the field's error.  Other
//!   attributes go on the `<input>`.
//! - `<.form_problem form={f}/>`: the problem with the whole form.
//! - `<.flash_group flash={@flash}/>`: the flash messages, which clear when
//!   clicked.
//! - `<.live_file_input upload={&@photo}/>` and `<.live_img_preview entry={e}/>`:
//!   an upload's file input, and a preview of a chosen image (see
//!   [`crate::upload`]).

use super::flash::Flash;
use super::form::Form;
use super::html::escape;
use super::i18n::Lang;
use haplak_message::Message;
use super::rendered::{Dynamic, Rendered, Statics};

pub trait Template {
    fn render(&self, lang: &Lang) -> Rendered;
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
    pub attrs: Rendered,
    pub inner: Rendered,
}

impl Template for Navigate<'_> {
    fn render(&self, _: &Lang) -> Rendered {
        const S: &[&str] = &["<a href=\"", "\" data-phx-link=\"redirect\" data-phx-link-state=\"push\"", ">", "</a>"];
        link(S, self.to, &self.attrs, &self.inner)
    }
}

/// `<.patch to="?page=2">Next</.patch>`: a link that changes the URL of the
/// current live view, which sees it in `handle_params` (HEEx's
/// `<.link patch>`).  `attrs` holds the other attributes, for the `<a>`.
pub struct Patch<'a> {
    pub to: &'a str,
    pub attrs: Rendered,
    pub inner: Rendered,
}

impl Template for Patch<'_> {
    fn render(&self, _: &Lang) -> Rendered {
        const S: &[&str] = &["<a href=\"", "\" data-phx-link=\"patch\" data-phx-link-state=\"push\"", ">", "</a>"];
        link(S, self.to, &self.attrs, &self.inner)
    }
}

/// A live link, whose statics say how the client follows it.
fn link(statics: Statics, to: &str, attrs: &Rendered, inner: &Rendered) -> Rendered {
    Rendered::new(statics, vec![Dynamic::Text(escape(to)), Dynamic::Nested(attrs.clone()), Dynamic::Nested(inner.clone())])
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
    fn render(&self, lang: &Lang) -> Rendered {
        const S: &[&str] = &["", "<input name=\"", "\" value=\"", "\"", ">", "", ""];
        const LABEL: &[&str] = &["<label>", " "];
        const CLOSE: &[&str] = &["</label>"];
        const ERROR: &[&str] = &["<span class=\"field-error\">", "</span>"];
        let label = self.label.map_or_else(nothing, |l| Dynamic::Nested(Rendered::new(LABEL, vec![Dynamic::Text(escape(l))])));
        let close = if self.label.is_some() { Dynamic::Nested(Rendered::fixed(CLOSE)) } else { nothing() };
        let error = self.form.error(self.name).map_or_else(nothing, |e| Dynamic::Nested(Rendered::new(ERROR, vec![Dynamic::Text(escape(&lang.t(e)))])));
        Rendered::new(
            S,
            vec![
                label,
                Dynamic::Text(escape(self.name)),
                Dynamic::Text(escape(self.form.value(self.name))),
                Dynamic::Nested(self.attrs.clone()),
                close,
                error,
            ],
        )
    }
}

/// `<.form_problem form={f}/>`: the problem with the whole form, if any.
pub struct FormProblem<'a> {
    pub form: &'a Form,
}

impl Template for FormProblem<'_> {
    fn render(&self, lang: &Lang) -> Rendered {
        const S: &[&str] = &["", ""];
        const P: &[&str] = &["<p class=\"error\" role=\"alert\">", "</p>"];
        let p = self.form.problem().map_or_else(nothing, |m| Dynamic::Nested(Rendered::new(P, vec![Dynamic::Text(escape(&lang.t(m)))])));
        Rendered::new(S, vec![p])
    }
}

/// `<.flash_group flash={@flash}/>`: the `info` and `error` flash, then any of another kind
/// (whose class it is), each cleared when clicked (by the built-in `lv:clear-flash` event).
pub struct FlashGroup<'a> {
    pub flash: &'a Flash,
}

impl Template for FlashGroup<'_> {
    fn render(&self, lang: &Lang) -> Rendered {
        const S: &[&str] = &["", "", "", ""];
        const OTHER: &[&str] = &["<p class=\"", "\" role=\"status\" phx-click=\"lv:clear-flash\" phx-value-key=\"", "\">", "</p>", ""];
        const INFO: &[&str] = &["<p class=\"info\" role=\"status\" phx-click=\"lv:clear-flash\" phx-value-key=\"info\">", "</p>"];
        const ERROR: &[&str] = &["<p class=\"error\" role=\"alert\" phx-click=\"lv:clear-flash\" phx-value-key=\"error\">", "</p>"];
        let one = |statics, m: Option<&Message>| m.map_or_else(nothing, |m| Dynamic::Nested(Rendered::new(statics, vec![Dynamic::Text(escape(&lang.t(m)))])));
        let text = |t: &str| Dynamic::Text(escape(t));
        let others = self.flash.others().rev().fold(nothing(), |after, (kind, m)| Dynamic::Nested(Rendered::new(OTHER, vec![text(kind), text(kind), text(&lang.t(m)), after])));
        Rendered::new(S, vec![one(INFO, self.flash.info()), one(ERROR, self.flash.error()), others])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_carry_the_attributes_the_client_navigates_by() {
        let inner = Rendered::fixed(&["Accounts & more"]);
        let none = Rendered::fixed(&[""]);
        assert_eq!(
            Navigate { to: "/a?x=1&y=2", attrs: none.clone(), inner: inner.clone() }.render(&Lang::default()).to_html(),
            r#"<a href="/a?x=1&amp;y=2" data-phx-link="redirect" data-phx-link-state="push">Accounts & more</a>"#
        );
        let class = Rendered::fixed(&[r#" class="logo""#]);
        assert_eq!(
            Patch { to: "?p=2", attrs: class, inner }.render(&Lang::default()).to_html(),
            r#"<a href="?p=2" data-phx-link="patch" data-phx-link-state="push" class="logo">Accounts & more</a>"#
        );
    }

    #[test]
    fn inputs_show_their_value_label_and_error() {
        let mut f = Form::with(&[("amount", "1<2")]);
        let attrs = Rendered::fixed(&[" required inputmode=\"decimal\""]);
        let input = |f: &Form, label| Input { form: f, name: "amount", label, attrs: attrs.clone() }.render(&Lang::default()).to_html();
        assert_eq!(
            input(&f, Some("Amount, £")),
            r#"<label>Amount, £ <input name="amount" value="1&lt;2" required inputmode="decimal"></label>"#
        );
        f.update(&crate::pure::params::Params::from_urlencoded("amount=x"), true);
        f.set_error("amount", Message::new("not an amount"));
        assert_eq!(input(&f, None), r#"<input name="amount" value="x" required inputmode="decimal"><span class="field-error">not an amount</span>"#);
        assert_eq!(FormProblem { form: &f }.render(&Lang::default()).to_html(), "");
        f.set_problem(Message::new("refused"));
        assert_eq!(FormProblem { form: &f }.render(&Lang::default()).to_html(), r#"<p class="error" role="alert">refused</p>"#);
    }

    #[test]
    fn the_flash_group_shows_each_kind() {
        let mut flash = Flash::new();
        assert_eq!(FlashGroup { flash: &flash }.render(&Lang::default()).to_html(), "");
        flash.put("notice", Message::new("Another kind"));
        let other = r#"<p class="notice" role="status" phx-click="lv:clear-flash" phx-value-key="notice">Another kind</p>"#;
        assert_eq!(FlashGroup { flash: &flash }.render(&Lang::default()).to_html(), other);
        flash.clear("notice");
        flash.put("info", Message::new("Saved & done"));
        let html = FlashGroup { flash: &flash }.render(&Lang::default()).to_html();
        assert_eq!(html, r#"<p class="info" role="status" phx-click="lv:clear-flash" phx-value-key="info">Saved &amp; done</p>"#);
    }
}
