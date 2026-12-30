//! Escaping, and how values become template slots: [`ToDynamic`] for text
//! and nested templates, [`AttrValue`] for attributes.

use super::i18n::Lang;
use super::rendered::{Dynamic, Rendered};
use jiff::Timestamp;
use haplak_message::{Arg, Message, Money};

/// `s` with `&`, `<`, `>`, `"` and `'` escaped, so it is safe as text or as
/// a quoted attribute value.
pub fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

/// HTML that is inserted as it is, unescaped.  Only for HTML the program
/// made itself, never for anything a user typed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Safe(pub String);

/// A value interpolated into a template's text with `{expr}`.  Text is
/// escaped; a [`Rendered`] (a component, or `{@inner}`) is nested.
/// The text [`escape`] escaped: its five entities back to their characters.
pub fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let (c, len) = [("&amp;", '&'), ("&lt;", '<'), ("&gt;", '>'), ("&quot;", '"'), ("&#39;", '\'')]
            .iter()
            .find(|(e, _)| rest.starts_with(e))
            .map_or(('&', 1), |(e, c)| (*c, e.len()));
        out.push(c);
        rest = &rest[len..];
    }
    out.push_str(rest);
    out
}

/// A value as plain text (a text template's `{expr}`): as it would be shown
/// on a page, in the viewer's language, but not escaped.
pub fn text_of<T: ToDynamic + ?Sized>(value: &T, lang: &Lang) -> String {
    match value.to_dynamic(lang) {
        Dynamic::Text(s) => unescape(&s),
        Dynamic::Nested(r) => r.to_html(),
        other => unescape(&Rendered::new(&["", ""], vec![other]).to_html()),
    }
}

pub trait ToDynamic {
    fn to_dynamic(&self, lang: &Lang) -> Dynamic;
}

impl ToDynamic for str {
    fn to_dynamic(&self, _: &Lang) -> Dynamic {
        Dynamic::Text(escape(self))
    }
}

impl ToDynamic for String {
    fn to_dynamic(&self, _: &Lang) -> Dynamic {
        Dynamic::Text(escape(self))
    }
}

impl ToDynamic for Safe {
    fn to_dynamic(&self, _: &Lang) -> Dynamic {
        Dynamic::Text(self.0.clone())
    }
}

impl ToDynamic for Rendered {
    fn to_dynamic(&self, _: &Lang) -> Dynamic {
        Dynamic::Nested(self.clone())
    }
}

impl ToDynamic for Dynamic {
    fn to_dynamic(&self, _: &Lang) -> Dynamic {
        self.clone()
    }
}

/// In the viewer's language.
impl ToDynamic for Message {
    fn to_dynamic(&self, lang: &Lang) -> Dynamic {
        Dynamic::Text(escape(&lang.t(self)))
    }
}

/// With the currency's symbol, where the viewer's locale puts it.
impl ToDynamic for Money {
    fn to_dynamic(&self, lang: &Lang) -> Dynamic {
        Dynamic::Text(escape(&lang.money(*self)))
    }
}

/// A date and time, in the viewer's locale and time zone.
impl ToDynamic for Timestamp {
    fn to_dynamic(&self, lang: &Lang) -> Dynamic {
        Dynamic::Text(escape(&lang.time(*self)))
    }
}

/// A message's argument shown by itself: text as it is, numbers, amounts
/// and times in the viewer's locale, a message translated.
impl ToDynamic for Arg {
    fn to_dynamic(&self, lang: &Lang) -> Dynamic {
        Dynamic::Text(escape(&match self {
            Arg::Text(t) => t.clone(),
            Arg::Int(n) => lang.number(*n),
            Arg::Money(m) => lang.money(*m),
            Arg::Time(t) => lang.time(*t),
            Arg::Date(t) => lang.date(*t),
            Arg::Message(m) => lang.t(m),
        }))
    }
}

impl<T: ToDynamic> ToDynamic for Option<T> {
    fn to_dynamic(&self, lang: &Lang) -> Dynamic {
        match self {
            Some(v) => v.to_dynamic(lang),
            None => Dynamic::Text(String::new()),
        }
    }
}

impl<T: ToDynamic + ?Sized> ToDynamic for &T {
    fn to_dynamic(&self, lang: &Lang) -> Dynamic {
        (**self).to_dynamic(lang)
    }
}

macro_rules! display_to_dynamic {
    ($($t:ty),*) => {$(
        impl ToDynamic for $t {
            fn to_dynamic(&self, _: &Lang) -> Dynamic {
                Dynamic::Text(escape(&self.to_string()))
            }
        }
    )*};
}
display_to_dynamic!(char, bool, f32, f64);

/// Whole numbers, with the viewer's digits and grouping.
macro_rules! number_to_dynamic {
    ($($t:ty),*) => {$(
        impl ToDynamic for $t {
            fn to_dynamic(&self, lang: &Lang) -> Dynamic {
                Dynamic::Text(escape(&lang.number(*self)))
            }
        }
    )*};
}
number_to_dynamic!(u8, u16, u32, u64, u128, usize, i8, i16, i32, i64, i128, isize);

pub trait AttrValue {
    fn attr(&self, name: &str) -> Dynamic;
}

fn quoted(name: &str, value: &str) -> Dynamic {
    Dynamic::Text(format!(" {name}=\"{}\"", escape(value)))
}

impl AttrValue for str {
    fn attr(&self, name: &str) -> Dynamic {
        quoted(name, self)
    }
}

impl AttrValue for String {
    fn attr(&self, name: &str) -> Dynamic {
        quoted(name, self)
    }
}

/// `true` gives the bare attribute (` disabled`), `false` leaves it out.
impl AttrValue for bool {
    fn attr(&self, name: &str) -> Dynamic {
        Dynamic::Text(if *self { format!(" {name}") } else { String::new() })
    }
}

impl<T: AttrValue> AttrValue for Option<T> {
    fn attr(&self, name: &str) -> Dynamic {
        match self {
            Some(v) => v.attr(name),
            None => Dynamic::Text(String::new()),
        }
    }
}

impl<T: AttrValue + ?Sized> AttrValue for &T {
    fn attr(&self, name: &str) -> Dynamic {
        (**self).attr(name)
    }
}

macro_rules! display_attr {
    ($($t:ty),*) => {$(
        impl AttrValue for $t {
            fn attr(&self, name: &str) -> Dynamic {
                quoted(name, &self.to_string())
            }
        }
    )*};
}
display_attr!(char, u8, u16, u32, u64, u128, usize, i8, i16, i32, i64, i128, isize, f32, f64);

/// Attributes that a component passes on: a template writes them with `<button {@rest}>`, and a
/// component is given them by a field marked `#[prop(rest)]`, which takes every attribute in its
/// tag that isn't one of its own fields.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Attrs(String);

impl Attrs {
    pub fn new() -> Self {
        Attrs::default()
    }

    /// With one more attribute.
    pub fn with(mut self, name: &str, value: &(impl AttrValue + ?Sized)) -> Self {
        self.push(name, value);
        self
    }

    pub fn push(&mut self, name: &str, value: &(impl AttrValue + ?Sized)) {
        if let Dynamic::Text(t) = value.attr(name) {
            self.0.push_str(&t);
        }
    }

    pub fn extend(&mut self, others: &Attrs) {
        self.0.push_str(&others.0);
    }

    /// With `others` too.
    pub fn and(mut self, others: &Attrs) -> Self {
        self.extend(others);
        self
    }

    /// The attributes as HTML, each with a space before it.
    pub fn to_dynamic(&self) -> Dynamic {
        Dynamic::Text(self.0.clone())
    }
}

/// Whether `html` is one element (with comments and space around it, perhaps), as LiveView's
/// client needs a stateful component to be.
pub fn is_one_element(html: &str) -> bool {
    const VOID: &[&str] = &["area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source", "track", "wbr"];
    let (mut rest, mut depth, mut elements) = (html, 0usize, 0usize);
    while !rest.is_empty() {
        if let Some(r) = rest.strip_prefix("<!--") {
            rest = r.find("-->").map_or("", |i| &r[i + 3..]);
        } else if let Some(r) = rest.strip_prefix("</") {
            depth = depth.saturating_sub(1);
            rest = r.find('>').map_or("", |i| &r[i + 1..]);
        } else if rest.starts_with('<') && rest[1..].starts_with(|c: char| c.is_ascii_alphabetic()) {
            elements += usize::from(depth == 0);
            let name = rest[1..].split(|c: char| c.is_whitespace() || matches!(c, '>' | '/')).next().unwrap_or("").to_ascii_lowercase();
            let Some(end) = tag_end(rest) else { return false };
            let closed = rest[..end].ends_with("/>") || VOID.contains(&name.as_str());
            rest = &rest[end..];
            if matches!(name.as_str(), "script" | "style" | "textarea" | "title") && !closed {
                let close = format!("</{name}");
                let Some(i) = rest.to_ascii_lowercase().find(&close) else { return false };
                rest = &rest[i..];
            }
            depth += usize::from(!closed);
        } else {
            let c = rest.chars().next().unwrap_or(' ');
            if depth == 0 && !c.is_whitespace() {
                return false;
            }
            rest = &rest[c.len_utf8()..];
        }
    }
    elements == 1 && depth == 0
}

/// Where the tag that `html` starts with ends, after its `>`.
fn tag_end(html: &str) -> Option<usize> {
    let mut quote = None;
    for (i, c) in html.char_indices() {
        match (quote, c) {
            (None, '"' | '\'') => quote = Some(c),
            (None, '>') => return Some(i + 1),
            (Some(q), c) if c == q => quote = None,
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(d: Dynamic) -> String {
        match d {
            Dynamic::Text(t) => t,
            other => panic!("not text: {other:?}"),
        }
    }

    #[test]
    fn text_is_escaped_unless_marked_safe() {
        let l = Lang::default();
        assert_eq!(text("<b>\"Tom\" & 'Jerry'</b>".to_dynamic(&l)), "&lt;b&gt;&quot;Tom&quot; &amp; &#39;Jerry&#39;&lt;/b&gt;");
        assert_eq!(text(Safe("<b>".into()).to_dynamic(&l)), "<b>");
        assert_eq!(text(4200u64.to_dynamic(&l)), "4,200");
        assert_eq!(text(u64::MAX.to_dynamic(&l)), "18,446,744,073,709,551,615");
        assert_eq!(text(u128::MAX.to_dynamic(&l)), "340,282,366,920,938,463,463,374,607,431,768,211,455");
        assert_eq!(text(i128::MIN.to_dynamic(&l)), "-170,141,183,460,469,231,731,687,303,715,884,105,728");
        assert_eq!(text(Money::gbp(-150).to_dynamic(&l)), "-£1.50");
        assert_eq!(text(None::<String>.to_dynamic(&l)), "");
        assert_eq!(text((&&"x").to_dynamic(&l)), "x");
    }

    #[test]
    fn attributes_carry_their_name_and_can_be_left_out() {
        assert_eq!(text("a\"b".attr("value")), " value=\"a&quot;b\"");
        assert_eq!(text(true.attr("disabled")), " disabled");
        assert_eq!(text(false.attr("disabled")), "");
        assert_eq!(text(None::<&str>.attr("class")), "");
        assert_eq!(text(7u32.attr("size")), " size=\"7\"");
    }

    #[test]
    fn a_component_is_one_element() {
        for one in ["<p>a</p>", " <!-- x --> <div class=\"a>b\"><p>a</p><br><img src=x></div>\n", "<input>", "<br/>", "<style>a > b {}</style>"] {
            assert!(is_one_element(one), "{one}");
        }
        for not in ["", "a", "<p>a</p><p>b</p>", "<p>a</p> b", "<p>", "<input><input>"] {
            assert!(!is_one_element(not), "{not}");
        }
    }

    #[test]
    fn attributes_are_passed_on() {
        let a = Attrs::new().with("id", "x\"y").with("disabled", &true).with("title", &None::<&str>);
        assert_eq!(a.and(&Attrs::new().with("phx-click", "go")).to_dynamic(), Dynamic::Text(" id=\"x&quot;y\" disabled phx-click=\"go\"".into()));
    }
}
