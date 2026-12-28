//! Mailbox names. Clients that haven't enabled `UTF8=ACCEPT` see them in IMAP's modified
//! UTF-7 (RFC 3501, 5.1.3): `&` begins base 64 of UTF-16, with `,` for `/`, ended by `-`, and
//! `&-` is `&` itself. Paths have `/` between their parts.

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+,";

/// The separator between a path's parts.
pub const SEPARATOR: char = '/';

/// `name` in modified UTF-7.
pub fn encode(name: &str) -> String {
    let mut out = String::new();
    let mut wide: Vec<u16> = Vec::new();
    let flush = |wide: &mut Vec<u16>, out: &mut String| {
        if wide.is_empty() {
            return;
        }
        let bytes: Vec<u8> = wide.iter().flat_map(|u| u.to_be_bytes()).collect();
        out.push('&');
        for chunk in bytes.chunks(3) {
            let n = chunk.iter().enumerate().fold(0u32, |n, (i, b)| n | (u32::from(*b) << (16 - 8 * i)));
            for i in 0..=chunk.len() {
                out.push(char::from(B64[((n >> (18 - 6 * i)) & 63) as usize]));
            }
        }
        out.push('-');
        wide.clear();
    };
    for c in name.chars() {
        if (' '..='~').contains(&c) {
            flush(&mut wide, &mut out);
            if c == '&' {
                out.push_str("&-");
            } else {
                out.push(c);
            }
        } else {
            wide.extend(c.encode_utf16(&mut [0; 2]).iter());
        }
    }
    flush(&mut wide, &mut out);
    out
}

/// A name in modified UTF-7, as UTF-8: `None` if it isn't valid, which is refused. A name with
/// characters outside ASCII (from a client that sent UTF-8 without saying so) is taken as it
/// is.
pub fn decode(name: &str) -> Option<String> {
    if !name.is_ascii() {
        return Some(name.to_string());
    }
    let mut out = String::new();
    let mut rest = name;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        let after = &rest[at + 1..];
        let end = after.find('-')?;
        let run = &after[..end];
        rest = &after[end + 1..];
        if run.is_empty() {
            out.push('&');
            continue;
        }
        let mut bits = 0u32;
        let mut n = 0;
        let mut wide = Vec::new();
        for b in run.bytes() {
            let v = B64.iter().position(|c| *c == b)? as u32;
            bits = (bits << 6) | v;
            n += 6;
            if n >= 16 {
                n -= 16;
                wide.push((bits >> n) as u16);
                bits &= (1 << n) - 1;
            }
        }
        // Left-over bits must be zero padding, less than one character.
        if bits != 0 || n >= 6 {
            return None;
        }
        let decoded = String::from_utf16(&wide).ok()?;
        // Printable ASCII must not be encoded.
        if decoded.chars().any(|c| (' '..='~').contains(&c)) {
            return None;
        }
        out.push_str(&decoded);
    }
    out.push_str(rest);
    Some(out)
}

/// Whether `name` matches a LIST pattern: `*` matches anything, `%` anything but the
/// separator. `INBOX` matches whatever its case.
pub fn matches(pattern: &str, name: &str) -> bool {
    let fold = |s: &str| if s.len() >= 5 && s[..5].eq_ignore_ascii_case("INBOX") && (s.len() == 5 || s[5..].starts_with(SEPARATOR)) { format!("INBOX{}", &s[5..]) } else { s.to_string() };
    let (pattern, name) = (fold(pattern), fold(name));
    fn go(p: &[char], n: &[char]) -> bool {
        match p.split_first() {
            None => n.is_empty(),
            Some(('*', rest)) => (0..=n.len()).any(|i| go(rest, &n[i..])),
            Some(('%', rest)) => (0..=n.len()).take_while(|i| *i == 0 || n[i - 1] != SEPARATOR).any(|i| go(rest, &n[i..])),
            Some((c, rest)) => n.first() == Some(c) && go(rest, &n[1..]),
        }
    }
    go(&pattern.chars().collect::<Vec<_>>(), &name.chars().collect::<Vec<_>>())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_go_both_ways() {
        for (plain, wire) in [("Entwürfe", "Entw&APw-rfe"), ("~peter/mail/台北/日本語", "~peter/mail/&U,BTFw-/&ZeVnLIqe-"), ("Tom & Jerry", "Tom &- Jerry"), ("Sent", "Sent"), ("😀", "&2D3eAA-")] {
            assert_eq!(encode(plain), wire);
            assert_eq!(decode(wire).as_deref(), Some(plain));
        }
        // Unended, not base 64, ASCII encoded, and bits left over.
        for bad in ["&U,BTF", "&!!-", "&AGE-", "&APw"] {
            assert_eq!(decode(bad), None, "{bad}");
        }
        assert_eq!(decode("Entwürfe").as_deref(), Some("Entwürfe"));
    }

    #[test]
    fn patterns_match() {
        assert!(matches("*", "Work/Invoices"));
        assert!(matches("%", "Work") && !matches("%", "Work/Invoices"));
        assert!(matches("Work/%", "Work/Invoices"));
        assert!(matches("inbox", "INBOX") && matches("Inbox/%", "INBOX/Lists"));
        assert!(!matches("Inboxes", "INBOX"));
        assert!(matches("W*s", "Work/Invoices") && !matches("W%s", "Work/Invoices"));
    }
}
