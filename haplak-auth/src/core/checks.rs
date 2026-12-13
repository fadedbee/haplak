//! The rules for what people type: usernames, passwords and email addresses.

use haplak_view::{Message, msg};

pub const USERNAME_MIN: usize = 3;
pub const USERNAME_MAX: usize = 32;
pub const PASSWORD_MIN: usize = 8;
pub const PASSWORD_MAX: usize = 128;

/// 3 to 32 characters: lower-case letters, digits, `.`, `_` and `-`, starting with a
/// letter or digit.
pub fn check_username(name: &str) -> Result<(), Message> {
    let ok_char = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-');
    let starts_ok = name.chars().next().is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
    if !(USERNAME_MIN..=USERNAME_MAX).contains(&name.len()) || !starts_ok || !name.chars().all(ok_char) {
        return Err(msg!("auth-username-invalid", min = USERNAME_MIN, max = USERNAME_MAX));
    }
    Ok(())
}

/// The characters of a generated password: letters, digits and `_`, which a double-click
/// selects as one word in a terminal or a browser, so the password copies whole.
pub const GENERATED_ALPHABET: &[u8; 63] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789_";
/// A generated password's length: 22 of 63 characters, about 131 random bits.
pub const GENERATED_LEN: usize = 22;

/// A password made from random bytes (`next` gives one each call): [`GENERATED_LEN`]
/// characters of [`GENERATED_ALPHABET`], each equally likely, since bytes of 252 (4 × 63)
/// and above are skipped.
pub fn generated_password(mut next: impl FnMut() -> u8) -> String {
    let mut password = String::with_capacity(GENERATED_LEN);
    while password.len() < GENERATED_LEN {
        let b = next();
        if b < 252 {
            password.push(GENERATED_ALPHABET[usize::from(b % 63)] as char);
        }
    }
    password
}

/// A username as typed, normalised (trimmed, lower case) and checked.
pub fn parse_username(typed: &str) -> Result<String, Message> {
    let name = typed.trim().to_lowercase();
    check_username(&name)?;
    Ok(name)
}

/// 8 to 128 characters.
pub fn check_password(password: &str) -> Result<(), Message> {
    let n = password.chars().count();
    if !(PASSWORD_MIN..=PASSWORD_MAX).contains(&n) {
        return Err(msg!("auth-password-length", min = PASSWORD_MIN, max = PASSWORD_MAX));
    }
    Ok(())
}

/// The longest address (RFC 5321's path limit, less the angle brackets).
pub const EMAIL_MAX: usize = 254;

/// An email address as typed, trimmed and checked: one `@`, something before it, a domain
/// with a dot after it, no spaces, at most 254 characters. Mail servers judge the rest
/// (and the confirmation email proves it).
pub fn parse_email(typed: &str) -> Result<String, Message> {
    let a = typed.trim();
    let bad = || msg!("auth-email-invalid");
    let (local, domain) = a.split_once('@').ok_or_else(bad)?;
    let domain_ok = domain.contains('.') && !domain.starts_with('.') && !domain.ends_with('.') && !domain.contains('@');
    if a.len() > EMAIL_MAX || local.is_empty() || !domain_ok || a.chars().any(|c| c.is_whitespace() || c.is_control() || matches!(c, '<' | '>' | '"' | ',')) {
        return Err(bad());
    }
    // In lower case, so one address is one address, however it is typed.
    Ok(a.to_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usernames() {
        assert_eq!(parse_username("  Ann.Smith "), Ok("ann.smith".into()));
        assert_eq!(parse_username("a_1-b"), Ok("a_1-b".into()));
        for bad in ["ab", "-ann", ".ann", "an n", "ann!", "ånn", &"a".repeat(33)] {
            assert!(parse_username(bad).is_err(), "{bad:?}");
        }
        assert!(parse_username(&"a".repeat(32)).is_ok());
    }

    #[test]
    fn email_addresses() {
        assert_eq!(parse_email("  Ann@Example.com "), Ok("ann@example.com".into()));
        for bad in ["ann", "@example.com", "ann@", "ann@example", "ann@.com", "ann@example.", "a b@example.com", "ann@x@example.com", "<ann@example.com>"] {
            assert!(parse_email(bad).is_err(), "{bad:?}");
        }
        assert!(parse_email(&format!("{}@example.com", "a".repeat(250))).is_err());
    }

    #[test]
    fn generated_passwords_use_every_character_evenly_and_copy_whole() {
        let mut b = 0u8;
        let password = generated_password(|| {
            b = b.wrapping_add(1);
            b
        });
        assert_eq!(password, "BCDEFGHIJKLMNOPQRSTUVW");
        // Bytes of 252 and above are skipped; 251 is the last character, 63 the first.
        let mut bytes = [252, 255, 251, 63].into_iter().cycle();
        let password = generated_password(|| bytes.next().unwrap());
        assert_eq!(password, "_A".repeat(11));
        assert!(check_password(&password).is_ok());
        assert!(GENERATED_ALPHABET.iter().all(|&c| c.is_ascii_alphanumeric() || c == b'_'));
    }

    #[test]
    fn passwords() {
        assert!(check_password("1234567").is_err());
        assert!(check_password("12345678").is_ok());
        assert!(check_password(&"é".repeat(128)).is_ok(), "characters, not bytes");
        assert!(check_password(&"x".repeat(129)).is_err());
    }
}
