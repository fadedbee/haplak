//! Tokens: from text (the console), by [`lex`], or from a macro call's tokens, which
//! `query!` turns into [`Tok`]s itself, with its `{..}` groups as holes.

use super::QueryError;

/// Where a token is: byte offsets into the text, for [`lex`]'s tokens, or whatever numbers
/// the macro gave its tokens (their positions in the call), which it maps back to its spans.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Span {
    pub start: usize,
    pub end: usize,
}

impl Span {
    pub fn new(start: usize, end: usize) -> Span {
        Span { start, end }
    }

    /// From the start of one to the end of the other.
    pub fn to(self, other: Span) -> Span {
        Span { start: self.start.min(other.start), end: self.end.max(other.end) }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TokKind {
    /// A name or a keyword, as written.
    Word(String),
    /// A number as written: digits, perhaps a `-` before them and a `.` among them.
    Number(String),
    /// A string's contents, its escapes undone.
    Str(String),
    /// The macro's `{rust_expr}`: which hole it is (from 0), and its source text, for
    /// [`explain`](super::explain::explain).
    Hole { index: usize, text: String },
    /// `(` `)` `,` `.` `*` `=` `!=` `<` `<=` `>` `>=` `::`.
    Punct(&'static str),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tok {
    pub kind: TokKind,
    pub at: Span,
}

impl Tok {
    pub fn new(kind: TokKind, at: Span) -> Tok {
        Tok { kind, at }
    }
}

const PUNCTS: [&str; 12] = ["::", "!=", "<=", ">=", "<>", "(", ")", ",", ".", "*", "=", "<"];

/// The tokens of a query written as text, as the console's `select` takes it.
pub fn lex(text: &str) -> Result<Vec<Tok>, QueryError> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        let start = i;
        if c.is_ascii_whitespace() {
            i += 1;
        } else if c.is_ascii_alphabetic() || c == b'_' {
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                i += 1;
            }
            out.push(Tok::new(TokKind::Word(text[start..i].to_string()), Span::new(start, i)));
        } else if c.is_ascii_digit() || (c == b'-' && b.get(i + 1).is_some_and(u8::is_ascii_digit)) {
            i += 1;
            let mut dot = false;
            while i < b.len() && (b[i].is_ascii_digit() || b[i] == b'_' || (b[i] == b'.' && !dot && b.get(i + 1).is_some_and(u8::is_ascii_digit))) {
                dot |= b[i] == b'.';
                i += 1;
            }
            out.push(Tok::new(TokKind::Number(text[start..i].replace('_', "")), Span::new(start, i)));
        } else if c == b'"' {
            let mut s = String::new();
            i += 1;
            loop {
                let Some(ch) = text[i..].chars().next() else {
                    return Err(QueryError::new("this string has no closing `\"`", Span::new(start, i)));
                };
                i += ch.len_utf8();
                match ch {
                    '"' => break,
                    '\\' => {
                        let Some(next) = text[i..].chars().next() else { continue };
                        i += next.len_utf8();
                        match next {
                            '"' | '\\' => s.push(next),
                            'n' => s.push('\n'),
                            't' => s.push('\t'),
                            _ => return Err(QueryError::new(format!("`\\{next}` isn't an escape: write `\\\"`, `\\\\`, `\\n` or `\\t`"), Span::new(i - 1 - next.len_utf8(), i))),
                        }
                    }
                    _ => s.push(ch),
                }
            }
            out.push(Tok::new(TokKind::Str(s), Span::new(start, i)));
        } else if c == b'\'' {
            let end = text[i + 1..].find('\'').map_or(b.len(), |e| i + 2 + e);
            return Err(QueryError::new("strings use double quotes: `\"abc%\"`, not `'abc%'`", Span::new(start, end)));
        } else if c == b'{' {
            return Err(QueryError::new("values here are literals: `{..}` holes are for `query!` in Rust", Span::new(start, start + 1)));
        } else if let Some(p) = PUNCTS.iter().find(|p| text[i..].starts_with(**p)).or_else(|| (c == b'>').then_some(&">")) {
            let p: &'static str = if *p == "<>" { "!=" } else { p };
            i += if p == "!=" && text[i..].starts_with("<>") { 2 } else { p.len() };
            out.push(Tok::new(TokKind::Punct(p), Span::new(start, i)));
        } else {
            let ch = text[i..].chars().next().unwrap_or('?');
            return Err(QueryError::new(format!("`{ch}` has no meaning in a query"), Span::new(start, start + ch.len_utf8())));
        }
    }
    Ok(out)
}

/// The tokens of a query written as text with `query!`'s `{rust_expr}` holes, as the console's
/// `rust` command takes it: each `{..}` (its braces balanced) is a hole, numbered from 0.
pub fn lex_with_holes(text: &str) -> Result<Vec<Tok>, QueryError> {
    let mut out = Vec::new();
    let (mut from, mut index) = (0, 0);
    let shifted = |part: &str, offset: usize, out: &mut Vec<Tok>| -> Result<(), QueryError> {
        for mut t in lex(part).map_err(|e| QueryError::new(e.message, Span::new(e.at.start + offset, e.at.end + offset)))? {
            t.at = Span::new(t.at.start + offset, t.at.end + offset);
            out.push(t);
        }
        Ok(())
    };
    // Strings may hold braces: only those outside one open a hole.
    let b = text.as_bytes();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'"' => {
                i += 1;
                while i < b.len() && b[i] != b'"' {
                    i += if b[i] == b'\\' { 2 } else { 1 };
                }
                i += 1;
            }
            b'{' => {
                shifted(&text[from..i], from, &mut out)?;
                let (open, mut depth) = (i, 0);
                while i < b.len() {
                    depth += match b[i] {
                        b'{' => 1,
                        b'}' => -1,
                        _ => 0,
                    };
                    i += 1;
                    if depth == 0 {
                        break;
                    }
                }
                if depth != 0 {
                    return Err(QueryError::new("this `{` has no closing `}`", Span::new(open, open + 1)));
                }
                let inside = text[open + 1..i - 1].trim();
                if inside.is_empty() {
                    return Err(QueryError::new("this hole is empty: put a Rust expression in it", Span::new(open, i)));
                }
                out.push(Tok::new(TokKind::Hole { index, text: inside.to_string() }, Span::new(open, i)));
                index += 1;
                from = i;
            }
            _ => i += 1,
        }
    }
    shifted(&text[from..], from, &mut out)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(text: &str) -> Vec<TokKind> {
        lex(text).unwrap().into_iter().map(|t| t.kind).collect()
    }

    #[test]
    fn holes_are_lexed_with_their_braces_balanced() {
        use TokKind::*;
        let toks = lex_with_holes(r#"FROM P WHERE a = {x.y} AND b IN {&[1, 2]} AND c = "{no}" LIMIT {Vec::<u8>::new().len() + { 1 }}"#).unwrap();
        let holes: Vec<(usize, String)> = toks.iter().filter_map(|t| match &t.kind {
            Hole { index, text } => Some((*index, text.clone())),
            _ => None,
        }).collect();
        assert_eq!(holes, vec![(0, "x.y".into()), (1, "&[1, 2]".into()), (2, "Vec::<u8>::new().len() + { 1 }".into())]);
        assert!(toks.iter().any(|t| t.kind == Str("{no}".into())));
        let text = "FROM P WHERE a = {x}";
        let hole = toks_at(text, "{x}");
        assert_eq!(lex_with_holes(text).unwrap()[5].at, hole);
        assert_eq!(lex_with_holes("FROM P WHERE a = {x").unwrap_err().at, Span::new(17, 18));
        assert!(lex_with_holes("FROM P WHERE a = { }").unwrap_err().message.contains("empty"));
        assert_eq!(lex_with_holes("FROM P {x} 'a'").unwrap_err().at.start, 11, "errors after a hole are where they are in the text");
    }

    fn toks_at(text: &str, part: &str) -> Span {
        let start = text.find(part).unwrap();
        Span::new(start, start + part.len())
    }

    #[test]
    fn text_becomes_words_numbers_strings_and_punctuation() {
        use TokKind::*;
        assert_eq!(
            kinds(r#"FROM shop::Product WHERE stock <= -5 AND name LIKE "Brown \"B%" OR p.x<>1.5"#),
            vec![
                Word("FROM".into()), Word("shop".into()), Punct("::"), Word("Product".into()), Word("WHERE".into()), Word("stock".into()), Punct("<="), Number("-5".into()),
                Word("AND".into()), Word("name".into()), Word("LIKE".into()), Str("Brown \"B%".into()), Word("OR".into()), Word("p".into()), Punct("."), Word("x".into()), Punct("!="), Number("1.5".into()),
            ]
        );
        assert_eq!(kinds("1_000 a>=b c>d"), vec![Number("1000".into()), Word("a".into()), Punct(">="), Word("b".into()), Word("c".into()), Punct(">"), Word("d".into())]);
        assert_eq!(lex("  ab ").unwrap()[0].at, Span::new(2, 4));
    }

    #[test]
    fn single_quotes_holes_and_strange_characters_are_refused_where_they_are() {
        let e = lex("WHERE code LIKE 'ab%'").unwrap_err();
        assert!(e.message.contains("double quotes"), "{e}");
        assert_eq!(e.at, Span::new(16, 21));
        assert!(lex("WHERE n = {x}").unwrap_err().message.contains("holes"));
        assert_eq!(lex("a ; b").unwrap_err().at, Span::new(2, 3));
        assert!(lex(r#"x = "open"#).unwrap_err().message.contains("closing"));
        assert!(lex(r#"x = "\q""#).unwrap_err().message.contains("escape"));
    }
}
