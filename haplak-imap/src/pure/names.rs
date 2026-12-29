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

/// `path`, with `INBOX` in capitals if that is its first part: it's the one name whose case
/// doesn't matter.
pub fn canonical(path: &str) -> String {
    match path.split_at_checked(5) {
        Some((first, rest)) if first.eq_ignore_ascii_case("INBOX") && (rest.is_empty() || rest.starts_with(SEPARATOR)) => format!("INBOX{rest}"),
        _ => path.to_string(),
    }
}

/// Whether `name` matches a LIST pattern: `*` matches anything, `%` anything but the
/// separator. `INBOX` matches whatever its case. Takes time in proportion to the pattern's
/// length times the name's, whatever they are.
pub fn matches(pattern: &str, name: &str) -> bool {
    let pattern: Vec<char> = canonical(pattern).chars().collect();
    // Whether the first `i` of the pattern match the name so far, for each `i`.
    let mut so_far = vec![true];
    so_far.extend(pattern.iter().scan(true, |all, p| {
        *all &= matches!(p, '*' | '%');
        Some(*all)
    }));
    for c in canonical(name).chars() {
        let mut next = vec![false; so_far.len()];
        for (i, p) in pattern.iter().enumerate() {
            next[i + 1] = match p {
                // It takes this character too, or nothing at all.
                '*' => so_far[i + 1] || next[i],
                '%' => (so_far[i + 1] && c != SEPARATOR) || next[i],
                p => so_far[i] && *p == c,
            };
        }
        so_far = next;
    }
    so_far[pattern.len()]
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

    #[test]
    fn names_outside_ascii_match() {
        assert!(matches("*", "日本語") && matches("日本語", "日本語") && matches("日%", "日本語") && !matches("日", "日本語"));
        assert_eq!((canonical("日本語").as_str(), canonical("inbox/日本語").as_str()), ("日本語", "INBOX/日本語"));
    }

    /// Would take longer than anyone has, if it went back to try each `*` again.
    #[test]
    fn many_wildcards_take_no_time() {
        assert!(!matches(&("*a".repeat(500) + "b"), &"a".repeat(1000)));
        assert!(matches(&"*a".repeat(500), &"a".repeat(1000)));
    }

    /// The plainest matcher there is, for short names.
    fn plainly(p: &[u8], n: &[u8]) -> bool {
        match p.split_first() {
            None => n.is_empty(),
            Some((b'*', rest)) => (0..=n.len()).any(|i| plainly(rest, &n[i..])),
            Some((b'%', rest)) => (0..=n.len()).take_while(|i| !n[..*i].contains(&b'/')).any(|i| plainly(rest, &n[i..])),
            Some((c, rest)) => n.first() == Some(c) && plainly(rest, &n[1..]),
        }
    }

    #[test]
    fn every_short_pattern_matches_as_it_should() {
        let all = |letters: &[u8], longest: usize| {
            let mut all = vec![Vec::new()];
            let mut from = 0;
            for _ in 0..longest {
                let upto = all.len();
                for i in from..upto {
                    all.extend(letters.iter().map(|c| [all[i].as_slice(), &[*c]].concat()).collect::<Vec<_>>());
                }
                from = upto;
            }
            all
        };
        let names = all(b"ab/", 5);
        for p in all(b"a/*%", 5) {
            for n in &names {
                let (pattern, name) = (std::str::from_utf8(&p).unwrap(), std::str::from_utf8(n).unwrap());
                assert_eq!(matches(pattern, name), plainly(&p, n), "{pattern} {name}");
            }
        }
    }
}
