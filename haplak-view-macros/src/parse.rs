//! Parses a HEEx-like template into nodes.
//!
//! - Text is copied as it is.  `{expr}` interpolates a Rust expression, in
//!   which `@name` means `self.name`.
//! - `<tag a="x" b={expr} c>` ... `</tag>`.  Void elements (`<input>`) take
//!   no closing tag, and any element may be closed with `/>`.
//! - `:if={cond}`, `:for={pattern <- iter}`, `:key={expr}` and
//!   `:let={name = expr}` (binding `name` for the tag and its children) on a tag, and `:animate` and
//!   `:highlight`, which have no value.
//! - `<.name field={expr}>inner</.name>` calls a component, and `<:name :let={x} attr="y">`
//!   directly within it is one of its slots.
//! - `{expr}` in a tag puts an `Attrs`' attributes there.
//! - `@myself` is the stateful component whose template it is, for `phx-target`.
//! - No interpolation inside `<script>`, `<style>` or `<!-- comments -->`.

pub struct Pos {
    pub line: usize,
    pub col: usize,
}

impl std::fmt::Display for Pos {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}", self.line, self.col)
    }
}

pub enum Node {
    Text(String),
    Expr(String, Pos),
    Element(Element),
}

pub struct Element {
    pub name: String,
    pub pos: Pos,
    pub attrs: Vec<Attr>,
    pub children: Vec<Node>,
    /// Void, or written `<x/>`: no closing tag in the output.
    pub void: bool,
    pub self_closed: bool,
}

impl Element {
    /// `<:name>`: a block for the component it's in.
    pub fn is_slot(&self) -> bool {
        self.name.starts_with(':')
    }

    pub fn is_component(&self) -> bool {
        self.name.starts_with('.')
    }

    pub fn special(&self, name: &str) -> Option<(&str, &Pos)> {
        self.attrs.iter().find_map(|a| match a {
            Attr::Dynamic { name: n, expr, pos } if n == name => Some((expr.as_str(), pos)),
            _ => None,
        })
    }

    /// Whether it has `word`, one of [`WORDS`].
    pub fn says(&self, word: &str) -> bool {
        self.attrs.iter().any(|a| matches!(a, Attr::Static { name, .. } if name == word))
    }

    /// The first of [`WORDS`] that it has.
    pub fn word(&self) -> Option<&'static str> {
        WORDS.iter().copied().find(|w| self.says(w))
    }
}

/// What comes and goes moves.
pub const ANIMATE: &str = ":animate";
/// What comes, changes and goes is coloured.
pub const HIGHLIGHT: &str = ":highlight";
/// The special attributes that have no value.
pub const WORDS: [&str; 2] = [ANIMATE, HIGHLIGHT];

pub enum Attr {
    /// `name="value"` (with its quotes, as written) or a bare `name`.
    Static { name: String, value: Option<String> },
    Dynamic { name: String, expr: String, pos: Pos },
    /// `{expr}` alone: the attributes in an `Attrs`.
    Spread { expr: String, pos: Pos },
}

const VOID: &[&str] = &["area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source", "track", "wbr"];
const RAW_TEXT: &[&str] = &["script", "style"];

struct Parser<'a> {
    src: &'a str,
    i: usize,
}

pub fn parse(src: &str) -> Result<Vec<Node>, String> {
    let mut p = Parser { src, i: 0 };
    let nodes = p.nodes(None)?;
    Ok(nodes)
}

impl<'a> Parser<'a> {
    fn pos_at(&self, i: usize) -> Pos {
        let before = &self.src[..i];
        let line = before.matches('\n').count() + 1;
        let col = before.rfind('\n').map_or(i, |n| i - n - 1) + 1;
        Pos { line, col }
    }

    fn pos(&self) -> Pos {
        self.pos_at(self.i)
    }

    fn rest(&self) -> &'a str {
        &self.src[self.i..]
    }

    fn err<T>(&self, at: usize, msg: impl std::fmt::Display) -> Result<T, String> {
        Err(format!("{}: {msg}", self.pos_at(at)))
    }

    /// Nodes up to the closing tag of `parent` (or the end, at the top).
    fn nodes(&mut self, parent: Option<(&str, usize)>) -> Result<Vec<Node>, String> {
        let mut nodes = Vec::new();
        let mut text = String::new();
        loop {
            let rest = self.rest();
            if rest.is_empty() {
                if let Some((name, at)) = parent {
                    return self.err(at, format!("<{name}> is never closed"));
                }
                break;
            }
            if rest.starts_with("<!--") {
                let end = rest.find("-->").map(|e| e + 3).ok_or_else(|| format!("{}: unclosed comment", self.pos()))?;
                text.push_str(&rest[..end]);
                self.i += end;
            } else if rest.starts_with("<!") {
                let end = rest.find('>').map(|e| e + 1).ok_or_else(|| format!("{}: unclosed <!", self.pos()))?;
                text.push_str(&rest[..end]);
                self.i += end;
            } else if let Some(after) = rest.strip_prefix("</") {
                let at = self.i;
                let end = after.find('>').ok_or_else(|| format!("{}: unclosed closing tag", self.pos()))?;
                let name = after[..end].trim();
                match parent {
                    Some((p, _)) if p == name => {
                        self.i += 2 + end + 1;
                        break;
                    }
                    Some((p, _)) => return self.err(at, format!("</{name}> closes <{p}>")),
                    None => return self.err(at, format!("</{name}> has no opening tag")),
                }
            } else if rest.starts_with('<') && rest[1..].starts_with(|c: char| c.is_ascii_alphabetic() || c == '.' || c == ':') {
                flush(&mut text, &mut nodes);
                nodes.push(Node::Element(self.element()?));
            } else if rest.starts_with('{') {
                flush(&mut text, &mut nodes);
                let pos = self.pos();
                let expr = self.braced()?;
                nodes.push(Node::Expr(expr, pos));
            } else if rest.starts_with('}') {
                return self.err(self.i, "a '}' with no '{' (write {\"}\"} for a literal brace)");
            } else {
                let c = rest.chars().next().unwrap_or_default();
                text.push(c);
                self.i += c.len_utf8();
            }
        }
        flush(&mut text, &mut nodes);
        Ok(nodes)
    }

    /// `{...}`, with nested braces and string literals; returns the inside.
    fn braced(&mut self) -> Result<String, String> {
        let start = self.i;
        let b = self.src.as_bytes();
        let mut depth = 0usize;
        let mut j = self.i;
        while j < b.len() {
            match b[j] {
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        let inner = self.src[start + 1..j].to_string();
                        self.i = j + 1;
                        if inner.trim().is_empty() {
                            return self.err(start, "an empty {}");
                        }
                        return Ok(inner);
                    }
                }
                b'"' => {
                    j += 1;
                    while j < b.len() && b[j] != b'"' {
                        if b[j] == b'\\' {
                            j += 1;
                        }
                        j += 1;
                    }
                }
                _ => {}
            }
            j += 1;
        }
        self.err(start, "an unclosed {")
    }

    fn skip_space(&mut self) {
        let n = self.rest().len() - self.rest().trim_start().len();
        self.i += n;
    }

    fn element(&mut self) -> Result<Element, String> {
        let at = self.i;
        let pos = self.pos();
        self.i += 1;
        let name_len = self.rest().find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':'))).unwrap_or(self.rest().len());
        let name = self.rest()[..name_len].to_string();
        self.i += name_len;
        if name == "." {
            return self.err(at, "a component needs a name: <.name>");
        }
        if name == ":" {
            return self.err(at, "a slot needs a name: <:name>");
        }
        let mut attrs = Vec::new();
        let self_closed = loop {
            self.skip_space();
            let rest = self.rest();
            if rest.is_empty() {
                return self.err(at, format!("<{name} is never finished"));
            }
            if let Some(r) = rest.strip_prefix("/>") {
                let _ = r;
                self.i += 2;
                break true;
            }
            if rest.starts_with('>') {
                self.i += 1;
                break false;
            }
            attrs.push(self.attr(&name)?);
        };
        let lower = name.to_ascii_lowercase();
        let void = VOID.contains(&lower.as_str());
        let mut el = Element { name, pos, attrs, children: Vec::new(), void, self_closed };
        if self_closed || void {
            return Ok(el);
        }
        if RAW_TEXT.contains(&lower.as_str()) {
            let close = format!("</{lower}>");
            let end = self.rest().to_ascii_lowercase().find(&close).ok_or_else(|| format!("{}: <{lower}> is never closed", el.pos))?;
            el.children.push(Node::Text(self.rest()[..end].to_string()));
            self.i += end + close.len();
            return Ok(el);
        }
        el.children = self.nodes(Some((&el.name.clone(), at)))?;
        Ok(el)
    }

    fn attr(&mut self, tag: &str) -> Result<Attr, String> {
        let at = self.i;
        if self.rest().starts_with('{') {
            let pos = self.pos();
            let expr = self.braced()?;
            return Ok(Attr::Spread { expr, pos });
        }
        let len = self.rest().find(|c: char| c.is_whitespace() || matches!(c, '=' | '>' | '/' | '"' | '\'' | '{')).unwrap_or(self.rest().len());
        if len == 0 {
            return self.err(at, format!("<{tag}>: expected an attribute"));
        }
        let name = self.rest()[..len].to_string();
        self.i += len;
        self.skip_space();
        let word = WORDS.contains(&name.as_str());
        if word && self.rest().starts_with('=') {
            return self.err(at, format!("`{name}` has no value: colours, times and effects are set in the app's stylesheet (--haplak-added, say)"));
        }
        if !self.rest().starts_with('=') {
            if name.starts_with(':') && !word {
                return self.err(at, format!("{name} needs a value: {name}={{...}}"));
            }
            return Ok(Attr::Static { name, value: None });
        }
        self.i += 1;
        self.skip_space();
        let rest = self.rest();
        if rest.starts_with('{') {
            let pos = self.pos();
            let expr = self.braced()?;
            return Ok(Attr::Dynamic { name, expr, pos });
        }
        if name.starts_with(':') {
            return self.err(at, format!("{name} takes an expression: {name}={{...}}"));
        }
        let q = rest.chars().next().unwrap_or(' ');
        if q == '"' || q == '\'' {
            let end = rest[1..].find(q).ok_or_else(|| format!("{}: unclosed attribute value", self.pos()))?;
            let value = rest[..end + 2].to_string();
            self.i += end + 2;
            return Ok(Attr::Static { name, value: Some(value) });
        }
        let end = rest.find(|c: char| c.is_whitespace() || c == '>').unwrap_or(rest.len());
        let value = format!("\"{}\"", &rest[..end]);
        self.i += end;
        Ok(Attr::Static { name, value: Some(value) })
    }
}

fn flush(text: &mut String, nodes: &mut Vec<Node>) {
    if !text.is_empty() {
        nodes.push(Node::Text(std::mem::take(text)));
    }
}

/// `@name` → `self.name`, outside string literals, but `@myself` → `cx.myself()`.
pub fn assigns(expr: &str) -> String {
    let mut out = String::with_capacity(expr.len() + 8);
    let mut chars = expr.chars().peekable();
    let mut prev: Option<char> = None;
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                out.push(c);
                while let Some(d) = chars.next() {
                    out.push(d);
                    if d == '\\' {
                        if let Some(e) = chars.next() {
                            out.push(e);
                        }
                    } else if d == '"' {
                        break;
                    }
                }
            }
            '@' if !prev.is_some_and(|p| p.is_alphanumeric() || p == '_') && chars.peek().is_some_and(|n| n.is_alphabetic() || *n == '_') => {
                let word: String = chars.clone().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
                if word == "myself" {
                    out.push_str("cx.myself()");
                    chars.nth(word.len() - 1);
                    prev = Some('y');
                    continue;
                }
                out.push_str("self.");
            }
            c => out.push(c),
        }
        prev = Some(c);
    }
    out
}

/// `pattern <- iter`, split at the top-level `<-`.
pub fn split_for(src: &str) -> Option<(&str, &str)> {
    let b = src.as_bytes();
    let mut depth = 0i32;
    let mut in_str = false;
    let mut j = 0;
    while j + 1 < b.len() {
        let c = b[j];
        if in_str {
            if c == b'\\' {
                j += 1;
            } else if c == b'"' {
                in_str = false;
            }
        } else {
            match c {
                b'"' => in_str = true,
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => depth -= 1,
                b'<' if depth == 0 && b[j + 1] == b'-' => return Some((&src[..j], &src[j + 2..])),
                _ => {}
            }
        }
        j += 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn err(src: &str) -> String {
        match parse(src) {
            Ok(_) => panic!("{src:?} parsed"),
            Err(e) => e,
        }
    }

    #[test]
    fn templates_parse_into_text_expressions_and_elements() {
        let nodes = parse("<p class=\"a\" id={@id} hidden>Hi {@name}!</p><input name=x><br/>").unwrap();
        assert_eq!(nodes.len(), 3);
        let Node::Element(p) = &nodes[0] else { panic!() };
        assert_eq!((p.name.as_str(), p.attrs.len(), p.children.len()), ("p", 3, 3));
        assert!(matches!(&p.attrs[0], Attr::Static { value: Some(v), .. } if v == "\"a\""));
        assert!(matches!(&p.attrs[1], Attr::Dynamic { expr, .. } if expr == "@id"));
        assert!(matches!(&p.attrs[2], Attr::Static { value: None, .. }));
        let Node::Element(input) = &nodes[1] else { panic!() };
        assert!(input.void && input.children.is_empty());
        assert!(matches!(&input.attrs[0], Attr::Static { value: Some(v), .. } if v == "\"x\""));
        let Node::Element(br) = &nodes[2] else { panic!() };
        assert!(br.void && br.self_closed);
    }

    #[test]
    fn braces_in_expressions_strings_scripts_and_comments() {
        let nodes = parse("{format!(\"{} }}\", @x)}<style>a { b: c }</style><!-- {not} -->").unwrap();
        assert!(matches!(&nodes[0], Node::Expr(e, _) if e == "format!(\"{} }}\", @x)"));
        let Node::Element(style) = &nodes[1] else { panic!() };
        assert!(matches!(&style.children[0], Node::Text(t) if t == "a { b: c }"));
        assert!(matches!(&nodes[2], Node::Text(t) if t == "<!-- {not} -->"));
    }

    #[test]
    fn mistakes_are_reported_with_their_line_and_column() {
        assert_eq!(err("<div>\n  <p></div>"), "2:6: </div> closes <p>");
        assert_eq!(err("<div>"), "1:1: <div> is never closed");
        assert_eq!(err("a }"), "1:3: a '}' with no '{' (write {\"}\"} for a literal brace)");
        assert_eq!(err("{x"), "1:1: an unclosed {");
        assert_eq!(err("<p :if>"), "1:4: :if needs a value: :if={...}");
        assert_eq!(err("</p>"), "1:1: </p> has no opening tag");
        assert_eq!(err("<.table><: a></.table>"), "1:9: a slot needs a name: <:name>");
    }

    #[test]
    fn assigns_become_fields_outside_strings() {
        assert_eq!(assigns("@a.b + f(@c) + \"@d\" + x@e"), "self.a.b + f(self.c) + \"@d\" + x@e");
        assert_eq!(assigns("push(\"x\").target(@myself), @myself_too"), "push(\"x\").target(cx.myself()), self.myself_too");
        assert_eq!(split_for(" (k, v) <- @map.iter() "), Some((" (k, v) ", " @map.iter() ")));
        assert_eq!(split_for("x <- f(a <- b)"), Some(("x ", " f(a <- b)")));
        assert_eq!(split_for("x in y"), None);
    }
}
