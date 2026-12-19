//! The Sender Rewriting Scheme: forwarding a message from an address of our own, so SPF
//! passes, that leads its bounces back to the real sender.
//!
//! `SRS0=<hash>=<day>=<domain>=<local>@<ours>`. The hash is of the rest, with a key of ours,
//! so nobody else can make an address that has us send their mail on.

use crate::core::address::Address;
use ring::hmac;

/// How old an address may be when a bounce comes to it, in days.
pub const MAX_DAYS: u32 = 21;
/// The day wraps round after this many, as two base-32 digits hold.
const DAYS: u32 = 1024;
const BASE32: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

/// Makes and reads the addresses, with a key kept for nothing else.
pub struct Srs {
    key: hmac::Key,
    /// The domain of ours bounces come back to.
    domain: String,
}

/// Why an address isn't one to send a bounce on from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SrsError {
    /// It isn't an SRS address at all.
    NotSrs,
    /// We didn't make it.
    Forged,
    /// It's more than [`MAX_DAYS`] old.
    Expired,
}

impl Srs {
    pub fn new(key: &[u8], domain: &str) -> Srs {
        Srs { key: hmac::Key::new(hmac::HMAC_SHA256, key), domain: domain.to_ascii_lowercase() }
    }

    /// The hash: 50 bits, in base 32. In lower case first, as some servers change case.
    fn hash(&self, rest: &str) -> String {
        let tag = hmac::sign(&self.key, rest.to_lowercase().as_bytes());
        let bits = tag.as_ref()[..8].iter().fold(0u64, |n, b| n << 8 | *b as u64);
        (0..10).map(|i| BASE32[(bits >> (59 - 5 * i) & 31) as usize] as char).collect()
    }

    /// The address to forward `sender`'s mail from, on `day` (days since 1970). `None` if it
    /// would be too long to be an address.
    pub fn forward(&self, sender: &Address, day: u32) -> Option<Address> {
        let d = day % DAYS;
        let day = [BASE32[(d >> 5) as usize] as char, BASE32[(d & 31) as usize] as char].iter().collect::<String>();
        let rest = format!("{day}={}={}", sender.domain(), sender.local());
        Address::new(&format!("SRS0={}={rest}", self.hash(&rest)), &self.domain).ok()
    }

    /// Whom a bounce to `address` is for.
    pub fn reverse(&self, address: &Address, day: u32) -> Result<Address, SrsError> {
        let local = address.local();
        let is_srs = local.get(..5).is_some_and(|p| p.eq_ignore_ascii_case("SRS0="));
        if !is_srs || address.domain() != self.domain {
            return Err(SrsError::NotSrs);
        }
        let (hash, rest) = local[5..].split_once('=').ok_or(SrsError::NotSrs)?;
        // Compared as hashes of both, so how long it takes says nothing.
        let same = hmac::verify(&self.key, hash.to_ascii_uppercase().as_bytes(), hmac::sign(&self.key, self.hash(rest).as_bytes()).as_ref());
        same.map_err(|_| SrsError::Forged)?;
        let mut parts = rest.splitn(3, '=');
        let (Some(made), Some(domain), Some(local)) = (parts.next(), parts.next(), parts.next()) else { return Err(SrsError::NotSrs) };
        let made = made.bytes().try_fold(0, |n, b| Some(n * 32 + BASE32.iter().position(|c| *c == b.to_ascii_uppercase())? as u32)).ok_or(SrsError::NotSrs)?;
        if (day % DAYS + DAYS - made % DAYS) % DAYS > MAX_DAYS {
            return Err(SrsError::Expired);
        }
        Address::new(local, domain).map_err(|_| SrsError::NotSrs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn there_and_back_for_three_weeks() {
        let srs = Srs::new(b"key", "Mail.example.com");
        let carol = Address::parse("carol=x+y@example.net").unwrap();
        for day in [0, 1015, 20_804] {
            let a = srs.forward(&carol, day).unwrap();
            assert!(a.to_string().ends_with("=example.net=carol=x+y@mail.example.com"), "{a}");
            assert_eq!(srs.reverse(&a, day), Ok(carol.clone()));
            assert_eq!(srs.reverse(&a, day + MAX_DAYS), Ok(carol.clone()));
            assert_eq!(srs.reverse(&a, day + MAX_DAYS + 1), Err(SrsError::Expired));
            // Servers that change the case of what they bounce to.
            let lower = Address::parse(&a.to_string().to_lowercase()).unwrap();
            assert_eq!(srs.reverse(&lower, day), Ok(carol.clone()));
        }
    }

    #[test]
    fn only_our_own() {
        let srs = Srs::new(b"key", "mail.example.com");
        let a = srs.forward(&Address::parse("carol@example.net").unwrap(), 5).unwrap();
        let other = Address::parse(&a.to_string().replace("carol", "mallory")).unwrap();
        assert_eq!(srs.reverse(&other, 5), Err(SrsError::Forged));
        assert_eq!(Srs::new(b"other", "mail.example.com").reverse(&a, 5), Err(SrsError::Forged));
        for not in ["ann@mail.example.com", "SRS0=x@mail.example.com", "SRS0=a=b=c=d@elsewhere.example"] {
            assert_eq!(srs.reverse(&Address::parse(not).unwrap(), 5), Err(SrsError::NotSrs), "{not}");
        }
        assert_eq!(srs.forward(&Address::new(&"x".repeat(60), "example.net").unwrap(), 5), None);
    }
}
