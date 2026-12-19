//! The links handed on or sent by email: an invitation, a password reset, and an address's
//! confirmation. Each is a token signed with the cluster's secret (haplak-view's `Signer`), for
//! one purpose, with an age limit, so nothing is written to issue one:
//!
//! - an **invitation** carries who invited (their id), and a nonce that registering through it records
//!   (`InviteUsed`), so it registers one user;
//! - a **reset** carries the user's id and a tag of their current password hash, so any change
//!   of password (through it, or otherwise) spends it;
//! - a **password link**, made by an admin, carries the link's number and the same tag, so
//!   it works once, and not after any other change of password;
//! - a **confirmation** carries the user's id and a hash of the address, so it confirms only the
//!   address it was sent to (and the address isn't in the link).
//!
//! These functions check the signature, the purpose and the age; the caller checks them
//! against the database. Pure: times are passed in.

use ring::digest;
use haplak_view::core::token::Signer;
use haplak_view::{Message, msg};
use serde_json::json;

/// How long an invitation works.
pub const INVITE_SECS: i64 = 7 * 86_400;
/// How long a reset link works.
pub const RESET_SECS: i64 = 3_600;
/// How long an admin's link to choose a password works.
pub const PASSWORD_LINK_SECS: i64 = 7 * 86_400;
/// How long a confirmation link works.
pub const CONFIRM_SECS: i64 = 3 * 86_400;

fn bad() -> Message {
    msg!("auth-link-invalid")
}

fn read(signer: &Signer, purpose: &str, token: &str, now: i64, max_age: i64) -> Result<serde_json::Value, Message> {
    signer.verify(purpose, token, now, max_age).map_err(|_| bad())
}

fn field(v: &serde_json::Value, name: &str) -> Result<String, Message> {
    v[name].as_str().map(str::to_string).ok_or_else(bad)
}

fn id(v: &serde_json::Value, name: &str) -> Result<u64, Message> {
    v[name].as_u64().ok_or_else(bad)
}

pub fn invite_token(signer: &Signer, by: u64, nonce: &str, now: i64) -> String {
    signer.sign("auth-invite", &json!({"by": by, "n": nonce}), now)
}

/// Who invited (their id), and the invitation's nonce.
pub fn read_invite(signer: &Signer, token: &str, now: i64) -> Result<(u64, String), Message> {
    let v = read(signer, "auth-invite", token, now, INVITE_SECS)?;
    Ok((id(&v, "by")?, field(&v, "n")?))
}

/// The first 16 hex digits of the SHA-256 of a password hash: enough to tell that it
/// changed, and too little to help anyone guess it.
pub fn hash_tag(password_hash: &str) -> String {
    digest::digest(&digest::SHA256, password_hash.as_bytes()).as_ref()[..8].iter().map(|b| format!("{b:02x}")).collect()
}

pub fn reset_token(signer: &Signer, user: u64, password_hash: &str, now: i64) -> String {
    signer.sign("auth-reset", &json!({"u": user, "h": hash_tag(password_hash)}), now)
}

/// The user a reset link is for (their id), and the tag of the password hash it was made
/// for.
pub fn read_reset(signer: &Signer, token: &str, now: i64) -> Result<(u64, String), Message> {
    let v = read(signer, "auth-reset", token, now, RESET_SECS)?;
    Ok((id(&v, "u")?, field(&v, "h")?))
}

/// A link made by an admin: its row's number, and the user it is for.
pub fn password_link_token(signer: &Signer, link: u64, user: u64, password_hash: &str, now: i64) -> String {
    signer.sign("auth-password-link", &json!({"l": link, "u": user, "h": hash_tag(password_hash)}), now)
}

/// The link's number, the user it is for (their id), and the tag of the password hash it was
/// made for.
pub fn read_password_link(signer: &Signer, token: &str, now: i64) -> Result<(u64, u64, String), Message> {
    let v = read(signer, "auth-password-link", token, now, PASSWORD_LINK_SECS)?;
    Ok((id(&v, "l")?, id(&v, "u")?, field(&v, "h")?))
}

/// Confirms a recovery address, which a confirmation of the login address can't.
pub fn recovery_token(signer: &Signer, user: u64, address: &str, now: i64) -> String {
    signer.sign("auth-recovery", &json!({"u": user, "a": address_tag(address)}), now)
}

/// The user a recovery address's confirmation is for (their id), and its tag of the address.
pub fn read_recovery(signer: &Signer, token: &str, now: i64) -> Result<(u64, String), Message> {
    let v = read(signer, "auth-recovery", token, now, CONFIRM_SECS)?;
    Ok((id(&v, "u")?, field(&v, "a")?))
}

pub fn confirm_token(signer: &Signer, user: u64, address: &str, now: i64) -> String {
    signer.sign("auth-confirm", &json!({"u": user, "a": address_tag(address)}), now)
}

/// A confirmation link's tag of the address it was sent to.
pub fn address_tag(address: &str) -> String {
    digest::digest(&digest::SHA256, address.as_bytes()).as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

/// The user a confirmation link is for (their id), and its tag of the address (see
/// [`address_tag`]).
pub fn read_confirm(signer: &Signer, token: &str, now: i64) -> Result<(u64, String), Message> {
    let v = read(signer, "auth-confirm", token, now, CONFIRM_SECS)?;
    Ok((id(&v, "u")?, field(&v, "a")?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_link_is_for_its_purpose_and_its_time() {
        let s = Signer::new(b"the cluster's secret");
        let t = invite_token(&s, 7, "n1", 1_000);
        assert_eq!(read_invite(&s, &t, 1_100), Ok((7, "n1".into())));
        assert!(read_invite(&s, &t, 1_000 + INVITE_SECS + 1).is_err(), "too old");
        assert!(read_invite(&Signer::new(b"another secret"), &t, 1_100).is_err());
        assert!(read_reset(&s, &t, 1_100).is_err(), "an invitation is not a reset");

        let r = reset_token(&s, 7, "$argon2id$one", 1_000);
        assert_eq!(read_reset(&s, &r, 1_100), Ok((7, hash_tag("$argon2id$one"))));
        assert_ne!(hash_tag("$argon2id$one"), hash_tag("$argon2id$two"));
        assert!(read_reset(&s, &r, 1_000 + RESET_SECS + 1).is_err());

        let c = confirm_token(&s, 7, "ann@example.com", 1_000);
        assert_eq!(read_confirm(&s, &c, 1_000 + CONFIRM_SECS), Ok((7, address_tag("ann@example.com"))));
        assert!(!c.contains("example.com"), "the address isn't in the link");
        assert!(read_confirm(&s, &format!("{c}x"), 1_100).is_err(), "tampered");

        let l = password_link_token(&s, 3, 7, "$argon2id$one", 1_000);
        assert_eq!(read_password_link(&s, &l, 1_000 + PASSWORD_LINK_SECS), Ok((3, 7, hash_tag("$argon2id$one"))));
        assert!(read_password_link(&s, &l, 1_001 + PASSWORD_LINK_SECS).is_err());
        assert!(read_reset(&s, &l, 1_100).is_err() && read_password_link(&s, &r, 1_100).is_err(), "one isn't the other");

        let c = recovery_token(&s, 7, "ann@example.org", 1_000);
        assert_eq!(read_recovery(&s, &c, 1_100), Ok((7, address_tag("ann@example.org"))));
        assert!(read_confirm(&s, &c, 1_100).is_err(), "a recovery address isn't the login address");
    }
}
