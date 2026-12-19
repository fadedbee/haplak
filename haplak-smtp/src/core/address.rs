//! Email addresses, as envelopes carry them.

use std::fmt;

/// `local@domain`: the local part without quotes, the domain in lower case.
///
/// Printed, the local part is quoted if it needs to be, so an address can't end its
/// `<...>` early and add to a command.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Address {
    local: String,
    domain: String,
}

/// Why text isn't an address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NotAnAddress;

impl fmt::Display for NotAnAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("not an email address")
    }
}

impl std::error::Error for NotAnAddress {}

/// RFC 5322's atom characters, and (RFC 6531) any beyond ASCII.
fn atom(c: char) -> bool {
    c.is_ascii_alphanumeric() || "!#$%&'*+-/=?^_`{|}~".contains(c) || (!c.is_ascii() && !c.is_control() && !c.is_whitespace())
}

impl Address {
    /// From a local part without quotes, and a domain.
    pub fn new(local: &str, domain: &str) -> Result<Address, NotAnAddress> {
        let domain = domain.strip_suffix('.').unwrap_or(domain).to_lowercase();
        let label = |l: &str| !l.is_empty() && l.len() <= 63 && !l.starts_with('-') && !l.ends_with('-') && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || (!c.is_ascii() && c.is_alphanumeric()));
        let local_ok = !local.is_empty() && local.len() <= 64 && !local.chars().any(char::is_control);
        if !local_ok || domain.len() > 253 || !domain.split('.').all(label) {
            return Err(NotAnAddress);
        }
        Ok(Address { local: local.to_string(), domain })
    }

    /// Reads `ann@example.com` or `"ann b"@example.com` (no display name or brackets).
    pub fn parse(text: &str) -> Result<Address, NotAnAddress> {
        let (local, domain) = text.rsplit_once('@').ok_or(NotAnAddress)?;
        if let Some(quoted) = local.strip_prefix('"') {
            let quoted = quoted.strip_suffix('"').ok_or(NotAnAddress)?;
            let mut out = String::new();
            let mut chars = quoted.chars();
            while let Some(c) = chars.next() {
                match c {
                    '\\' => out.push(chars.next().ok_or(NotAnAddress)?),
                    '"' => return Err(NotAnAddress),
                    c => out.push(c),
                }
            }
            return Address::new(&out, domain);
        }
        if !dot_atom(local) {
            return Err(NotAnAddress);
        }
        Address::new(local, domain)
    }

    /// As [`parse`](Address::parse), for an address whose quotes a parser has taken off.
    pub fn unquoted(text: &str) -> Result<Address, NotAnAddress> {
        let (local, domain) = text.rsplit_once('@').ok_or(NotAnAddress)?;
        Address::new(local, domain)
    }

    pub fn local(&self) -> &str {
        &self.local
    }

    pub fn domain(&self) -> &str {
        &self.domain
    }

    /// Whether it needs SMTPUTF8 (RFC 6531) to be sent.
    pub fn needs_utf8(&self) -> bool {
        !self.local.is_ascii() || !self.domain.is_ascii()
    }

    /// The address to look mailboxes up by: in lower case, as nearly every mail server
    /// treats `Ann@` and `ann@` as one.
    pub fn key(&self) -> String {
        format!("{}@{}", self.local.to_lowercase(), self.domain)
    }
}

fn dot_atom(local: &str) -> bool {
    !local.is_empty() && local.split('.').all(|a| !a.is_empty() && a.chars().all(atom))
}

impl fmt::Display for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if dot_atom(&self.local) {
            return write!(f, "{}@{}", self.local, self.domain);
        }
        f.write_str("\"")?;
        for c in self.local.chars() {
            if matches!(c, '"' | '\\') {
                f.write_str("\\")?;
            }
            write!(f, "{c}")?;
        }
        write!(f, "\"@{}", self.domain)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_and_writes_addresses() {
        let a = Address::parse("Ann.Lee+shop@Example.COM").unwrap();
        assert_eq!((a.local(), a.domain(), a.to_string().as_str()), ("Ann.Lee+shop", "example.com", "Ann.Lee+shop@example.com"));
        assert_eq!(a.key(), "ann.lee+shop@example.com");
        assert_eq!(Address::parse(r#""a \"b\" c"@x.org"#).unwrap().local(), r#"a "b" c"#);
        assert!(Address::parse("jürgen@müller.example").unwrap().needs_utf8() && !a.needs_utf8());
        for bad in ["", "ann", "@x.org", "ann@", "a b@x.org", "a..b@x.org", ".a@x.org", "a@x..org", "a@-x.org", "a@x.org>", "a\r\n@x.org", "\"a@x.org", "a@b c", "\"a\"b\"@x.org"] {
            assert!(Address::parse(bad).is_err(), "{bad:?}");
        }
    }

    /// A local part a parser has unquoted can hold anything; printed, it can't leave its
    /// brackets.
    #[test]
    fn an_odd_local_part_is_quoted_again() {
        let a = Address::unquoted("x> SIZE=1 <y@x.org").unwrap();
        assert_eq!(a.to_string(), r#""x> SIZE=1 <y"@x.org"#);
        assert_eq!(Address::parse(&a.to_string()).unwrap(), a);
        assert!(Address::unquoted("x\r\nDATA@x.org").is_err());
    }
}
