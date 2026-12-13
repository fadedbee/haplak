//! Codes from an authenticator app (RFC 6238, TOTP), and what goes with them: base32 (RFC
//! 4648, as apps type secrets), the `otpauth://` URI a QR code carries, recovery codes, and
//! sealing secrets for storage. Pure: times, random bytes and keys are passed in.
//!
//! The parameters are the ones every authenticator app honours: HMAC-SHA1, six digits, and
//! 30-second steps. A code is accepted for the step before the current one, the current one
//! and the one after, so a node's clock may be 30 seconds out.

use ring::{aead, digest, hkdf, hmac};

/// Seconds per step.
pub const STEP_SECS: u64 = 30;
/// Digits per code.
pub const DIGITS: u32 = 6;
/// Bytes of a new secret (160 bits, as RFC 4226 recommends).
pub const SECRET_BYTES: usize = 20;
/// Recovery codes a user is given.
pub const RECOVERY_CODES: usize = 10;
/// Characters per recovery code.
pub const RECOVERY_LEN: usize = 10;

const BASE32: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

/// `bytes` in base32, without padding (as authenticator apps take secrets).
pub fn base32(bytes: &[u8]) -> String {
    let mut out = String::new();
    for chunk in bytes.chunks(5) {
        let mut buf = [0u8; 5];
        buf[..chunk.len()].copy_from_slice(chunk);
        let n = u64::from_be_bytes([0, 0, 0, buf[0], buf[1], buf[2], buf[3], buf[4]]);
        let chars = (chunk.len() * 8).div_ceil(5);
        for i in 0..chars {
            out.push(BASE32[((n >> (35 - 5 * i)) & 31) as usize] as char);
        }
    }
    out
}

/// Base32 as typed (any case, spaces and padding ignored), or `None` if it isn't.
pub fn from_base32(typed: &str) -> Option<Vec<u8>> {
    let mut bits = 0u64;
    let mut n = 0u32;
    let mut out = Vec::new();
    for c in typed.chars().filter(|c| !c.is_whitespace() && *c != '=') {
        let v = BASE32.iter().position(|&b| b as char == c.to_ascii_uppercase())? as u64;
        bits = (bits << 5) | v;
        n += 5;
        if n >= 8 {
            out.push((bits >> (n - 8)) as u8);
            n -= 8;
            bits &= (1 << n) - 1;
        }
    }
    Some(out)
}

/// The time step at `secs` since the Unix epoch.
pub fn step(secs: u64) -> u64 {
    secs / STEP_SECS
}

/// The code for `step` (RFC 4226's HOTP, with the step as the counter), as six digits.
pub fn code(secret: &[u8], step: u64) -> String {
    let key = hmac::Key::new(hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, secret);
    let mac = hmac::sign(&key, &step.to_be_bytes());
    let h = mac.as_ref();
    let at = (h[h.len() - 1] & 0x0f) as usize;
    let n = u32::from_be_bytes([h[at] & 0x7f, h[at + 1], h[at + 2], h[at + 3]]) % 10u32.pow(DIGITS);
    format!("{n:0width$}", width = DIGITS as usize)
}

/// The step a typed code is for, if it is one for the step before `now`'s, `now`'s or the one
/// after, and later than `last` (the last step accepted: a code works once). Spaces in what
/// was typed are ignored.
pub fn verify(secret: &[u8], typed: &str, now_secs: u64, last: u64) -> Option<u64> {
    let typed: String = typed.chars().filter(|c| !c.is_whitespace()).collect();
    if typed.len() != DIGITS as usize || !typed.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let now = step(now_secs);
    [now.saturating_sub(1), now, now + 1].into_iter().filter(|&s| s > last).find(|&s| constant_eq(code(secret, s).as_bytes(), typed.as_bytes()))
}

fn constant_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |d, (x, y)| d | (x ^ y)) == 0
}

/// The `otpauth://` URI an authenticator app reads from a QR code: the issuer (the app's
/// name) and the account (the user's username, or address).
pub fn uri(issuer: &str, account: &str, secret: &[u8]) -> String {
    // `%20` for a space, not `+`, which apps would show as a plus.
    let issuer = haplak_view::encode_segment(issuer);
    let account = haplak_view::encode_segment(account);
    format!("otpauth://totp/{issuer}:{account}?secret={}&issuer={issuer}&algorithm=SHA1&digits={DIGITS}&period={STEP_SECS}", base32(secret))
}

/// The recovery codes' characters: the generated passwords' alphabet, less `_`, `I`, `l`,
/// `O` and `0`, which are easy to misread on paper.
pub const RECOVERY_ALPHABET: &[u8; 58] = b"ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz123456789";

/// [`RECOVERY_CODES`] recovery codes from random bytes (`next` gives one each call): each
/// [`RECOVERY_LEN`] characters of [`RECOVERY_ALPHABET`], about 58 bits, each character
/// equally likely (bytes of 232, 4 × 58, and above are skipped).
pub fn recovery_codes(mut next: impl FnMut() -> u8) -> Vec<String> {
    (0..RECOVERY_CODES)
        .map(|_| {
            let mut code = String::with_capacity(RECOVERY_LEN);
            while code.len() < RECOVERY_LEN {
                let b = next();
                if b < 232 {
                    code.push(RECOVERY_ALPHABET[usize::from(b % 58)] as char);
                }
            }
            code
        })
        .collect()
}

/// How a recovery code is kept: the SHA-256 of it (as typed, spaces dropped), in hex. Enough
/// for 58 random bits; no slow hash is needed.
pub fn recovery_hash(code: &str) -> String {
    let code: String = code.chars().filter(|c| !c.is_whitespace()).collect();
    digest::digest(&digest::SHA256, code.as_bytes()).as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

/// The key secrets are sealed under: HKDF-SHA256 of the app's secret.
pub fn sealing_key(app_secret: &[u8]) -> [u8; 32] {
    struct Len;
    impl hkdf::KeyType for Len {
        fn len(&self) -> usize {
            32
        }
    }
    let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, b"haplak-auth").extract(app_secret);
    let mut key = [0u8; 32];
    prk.expand(&[b"haplak-auth totp v1"], Len).expect("32 bytes is a valid length").fill(&mut key).expect("filled");
    key
}

/// `secret`, sealed with AES-256-GCM under `key`, with `nonce` (random, never reused) and
/// user `id` as associated data, as hex: the nonce, then the ciphertext and tag.
pub fn seal(key: &[u8; 32], nonce: [u8; 12], id: u64, secret: &[u8]) -> String {
    let key = aead::LessSafeKey::new(aead::UnboundKey::new(&aead::AES_256_GCM, key).expect("a 32-byte key"));
    let mut out = secret.to_vec();
    key.seal_in_place_append_tag(aead::Nonce::assume_unique_for_key(nonce), aead::Aad::from(id.to_be_bytes()), &mut out).expect("sealing");
    nonce.iter().chain(out.iter()).map(|b| format!("{b:02x}")).collect()
}

/// A sealed secret, opened, if it was sealed under `key` for user `id`.
pub fn open(key: &[u8; 32], id: u64, sealed: &str) -> Option<Vec<u8>> {
    let bytes: Vec<u8> = (0..sealed.len()).step_by(2).map(|i| u8::from_str_radix(sealed.get(i..i + 2)?, 16).ok()).collect::<Option<_>>()?;
    if bytes.len() < 12 + 16 {
        return None;
    }
    let (nonce, rest) = bytes.split_at(12);
    let key = aead::LessSafeKey::new(aead::UnboundKey::new(&aead::AES_256_GCM, key).ok()?);
    let mut buf = rest.to_vec();
    let plain = key.open_in_place(aead::Nonce::try_assume_unique_for_key(nonce).ok()?, aead::Aad::from(id.to_be_bytes()), &mut buf).ok()?;
    Some(plain.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RFC 6238's test secret for SHA-1, and its vectors (truncated to six digits: the RFC
    /// gives eight, whose last six these are).
    #[test]
    fn rfc_6238_vectors() {
        let secret = b"12345678901234567890";
        for (secs, eight) in [(59u64, "94287082"), (1_111_111_109, "07081804"), (1_111_111_111, "14050471"), (1_234_567_890, "89005924"), (2_000_000_000, "69279037"), (20_000_000_000, "65353130")] {
            assert_eq!(code(secret, step(secs)), eight[2..], "at {secs}");
        }
    }

    /// RFC 4648's base32 vectors (without padding).
    #[test]
    fn rfc_4648_base32() {
        for (plain, encoded) in [("", ""), ("f", "MY"), ("fo", "MZXQ"), ("foo", "MZXW6"), ("foob", "MZXW6YQ"), ("fooba", "MZXW6YTB"), ("foobar", "MZXW6YTBOI")] {
            assert_eq!(base32(plain.as_bytes()), encoded);
            assert_eq!(from_base32(encoded).unwrap(), plain.as_bytes());
        }
        assert_eq!(from_base32("mzxw 6ytb oi==").unwrap(), b"foobar", "as typed");
        assert_eq!(from_base32("MZ1"), None, "1 isn't base32");
    }

    #[test]
    fn the_step_window_and_replays() {
        let secret = b"12345678901234567890";
        let now = 1_111_111_111;
        let s = step(now);
        assert_eq!(verify(secret, &code(secret, s), now, 0), Some(s));
        assert_eq!(verify(secret, &code(secret, s - 1), now, 0), Some(s - 1), "the step before");
        assert_eq!(verify(secret, &code(secret, s + 1), now, 0), Some(s + 1), "the step after");
        assert_eq!(verify(secret, &code(secret, s - 2), now, 0), None, "too old");
        assert_eq!(verify(secret, &code(secret, s), now, s), None, "used: a code works once");
        assert_eq!(verify(secret, &code(secret, s + 1), now, s), Some(s + 1));
        let spaced = format!("{} {}", &code(secret, s)[..3], &code(secret, s)[3..]);
        assert_eq!(verify(secret, &spaced, now, 0), Some(s));
        assert_eq!(verify(secret, "12345", now, 0), None);
        assert_eq!(verify(secret, "abcdef", now, 0), None);
    }

    #[test]
    fn the_uri() {
        let u = uri("Kettle & Crumb", "ann", b"12345678901234567890");
        assert!(u.starts_with("otpauth://totp/Kettle%20%26%20Crumb:ann?secret=GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ&issuer=Kettle%20%26%20Crumb"), "{u}");
        assert!(u.ends_with("&algorithm=SHA1&digits=6&period=30"));
    }

    #[test]
    fn recovery_codes_are_even_and_hashed() {
        let mut b = 0u8;
        let codes = recovery_codes(|| {
            b = b.wrapping_add(1);
            b
        });
        assert_eq!(codes.len(), RECOVERY_CODES);
        assert!(codes.iter().all(|c| c.len() == RECOVERY_LEN && c.bytes().all(|x| RECOVERY_ALPHABET.contains(&x))));
        assert_eq!(codes[0], "BCDEFGHJKL");
        let mut skip = [232, 255, 57, 0].into_iter().cycle();
        assert_eq!(recovery_codes(|| skip.next().unwrap())[0], "9A9A9A9A9A");
        assert_eq!(recovery_hash("ABCDE FGHJK"), recovery_hash("ABCDEFGHJK"));
        assert_ne!(recovery_hash("ABCDEFGHJK"), recovery_hash("ABCDEFGHJL"));
    }

    #[test]
    fn sealing() {
        let key = sealing_key(b"the app's secret");
        assert_ne!(key, sealing_key(b"another secret"));
        let sealed = seal(&key, [7; 12], 42, b"a twenty-byte secret");
        assert!(!sealed.contains(&base32(b"a twenty-byte secret")));
        assert_eq!(open(&key, 42, &sealed).as_deref(), Some(&b"a twenty-byte secret"[..]));
        assert_eq!(open(&key, 43, &sealed), None, "copied into another user's row, it doesn't open");
        assert_eq!(open(&sealing_key(b"another secret"), 42, &sealed), None);
        assert_eq!(open(&key, 42, &sealed[..20]), None);
        assert_eq!(open(&key, 42, "zz"), None);
    }
}
