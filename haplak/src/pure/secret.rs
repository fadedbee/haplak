//! The secret that cookies and forms are signed with.

/// The shortest secret taken, in bytes: as long as the SHA-256 hashes it signs with.
pub const SHORTEST: usize = 32;

/// Whether a secret file's `contents` will do. White space at its ends doesn't count towards
/// its length, though it is part of the secret.
pub fn check(contents: &[u8]) -> Result<(), String> {
    match contents.trim_ascii().len() {
        n if n >= SHORTEST => Ok(()),
        0 => Err("the secret is empty".into()),
        n => Err(format!("the secret is only {n} bytes long, and must be at least {SHORTEST}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_secrets_are_refused() {
        assert!(check(b"").unwrap_err().contains("empty") && check(b" \n\n").unwrap_err().contains("empty"));
        assert!(check(&[b'x'; 31]).unwrap_err().contains("31 bytes"));
        assert!(check(&[[b'x'; 31].as_slice(), &[b'\n'; 10]].concat()).is_err());
        check(&[b'x'; 32]).unwrap();
        check(&[[b'x'; 64].as_slice(), b"\n"].concat()).unwrap();
    }
}
