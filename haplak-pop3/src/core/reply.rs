/// `+OK`, and some words.
pub fn ok(text: &str) -> Vec<u8> {
    line("+OK", text)
}

/// `-ERR`, and some words: with a response code (RFC 2449), such as `AUTH` or `SYS/TEMP`.
pub fn err(code: Option<&str>, text: &str) -> Vec<u8> {
    match code {
        Some(code) => line("-ERR", &format!("[{code}] {text}")),
        None => line("-ERR", text),
    }
}

fn line(status: &str, text: &str) -> Vec<u8> {
    // A reply is one line, whatever it was given.
    let text: String = text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    if text.is_empty() { format!("{status}\r\n") } else { format!("{status} {text}\r\n") }.into_bytes()
}

/// `+OK` and lines, each dot-stuffed, ended by a line with a dot.
pub fn multiline(first: &str, lines: &[String]) -> Vec<u8> {
    let mut out = ok(first);
    for l in lines {
        out.extend(stuffed(l.as_bytes()));
    }
    out.extend(b".\r\n");
    out
}

/// A message, or its top, as a multi-line reply's lines: each line ending in CRLF (a lone
/// LF or CR is made one), a dot doubled at a line's start, and a dot alone at the end.
pub fn message(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len() + bytes.len() / 50 + 5);
    let mut start = true;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if start && b == b'.' {
            out.push(b'.');
        }
        match b {
            b'\r' => {
                out.extend(b"\r\n");
                if bytes.get(i + 1) == Some(&b'\n') {
                    i += 1;
                }
                start = true;
            }
            b'\n' => {
                out.extend(b"\r\n");
                start = true;
            }
            _ => {
                out.push(b);
                start = false;
            }
        }
        i += 1;
    }
    if !start {
        out.extend(b"\r\n");
    }
    out.extend(b".\r\n");
    out
}

fn stuffed(line: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(line.len() + 3);
    if line.first() == Some(&b'.') {
        out.push(b'.');
    }
    out.extend(line);
    out.extend(b"\r\n");
    out
}

/// A message's header and the first `lines` lines of its body (TOP).
pub fn top(bytes: &[u8], lines: u32) -> &[u8] {
    // The header ends at the first empty line.
    let mut at = 0;
    let mut end_of_header = bytes.len();
    while at < bytes.len() {
        let end = bytes[at..].iter().position(|b| *b == b'\n').map_or(bytes.len(), |p| at + p + 1);
        let line = &bytes[at..end];
        if line == b"\r\n" || line == b"\n" {
            end_of_header = end;
            break;
        }
        at = end;
    }
    let mut end = end_of_header;
    for _ in 0..lines {
        if end >= bytes.len() {
            break;
        }
        end = bytes[end..].iter().position(|b| *b == b'\n').map_or(bytes.len(), |p| end + p + 1);
    }
    &bytes[..end]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_are_dot_stuffed_with_crlf_line_ends() {
        assert_eq!(message(b"a\r\n.b\n..c\rd"), b"a\r\n..b\r\n...c\r\nd\r\n.\r\n");
        assert_eq!(message(b""), b".\r\n");
        assert_eq!(message(b".\r\n"), b"..\r\n.\r\n");
        assert_eq!(err(Some("AUTH"), "No\r\nway"), b"-ERR [AUTH] No  way\r\n");
        assert_eq!(multiline("2 messages", &["1 120".into(), ".x".into()]), b"+OK 2 messages\r\n1 120\r\n..x\r\n.\r\n");
    }

    #[test]
    fn top_is_the_header_and_some_lines() {
        let m = b"Subject: a\r\nTo: b\r\n\r\none\r\ntwo\r\nthree";
        assert_eq!(top(m, 0), b"Subject: a\r\nTo: b\r\n\r\n");
        assert_eq!(top(m, 2), b"Subject: a\r\nTo: b\r\n\r\none\r\ntwo\r\n");
        assert_eq!(top(m, 9), m);
        assert_eq!(top(b"Subject: no body", 3), b"Subject: no body");
    }
}
