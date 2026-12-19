//! Which servers take a domain's mail.

use crate::core::reply::Reply;

/// What DNS said when asked for a domain's MX records.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MxAnswer {
    /// Each with its preference, the lowest first choice. Empty if the domain has none.
    Records(Vec<(u16, String)>),
    /// There's no such domain.
    NoDomain,
    /// DNS couldn't say just now.
    Failed(String),
}

/// The servers to try for `domain`'s mail, in order. Those of equal preference are shuffled
/// by `seed`, to share the work (RFC 5321, 5.1). Any as good as `ours`, or worse, is left
/// out: sending to it would be going round in a circle.
///
/// The error is what becomes of the mail, as if a server had said it.
pub fn servers(domain: &str, mx: MxAnswer, ours: &str, seed: u64) -> Result<Vec<String>, Reply> {
    let mut records = match mx {
        MxAnswer::Records(r) => r,
        MxAnswer::NoDomain => return Err(Reply::new(550, (5, 1, 2), format!("There's no such domain as {domain}"))),
        MxAnswer::Failed(e) => return Err(Reply::new(451, (4, 4, 3), format!("Looking up {domain}: {e}"))),
    };
    let name = |n: &str| n.trim_end_matches('.').to_ascii_lowercase();
    // A domain with no MX takes its own mail; one with a null MX (RFC 7505) takes none.
    if records.is_empty() {
        return Ok(vec![name(domain)]);
    }
    if records.iter().any(|(_, n)| name(n).is_empty()) {
        return Err(Reply::new(556, (5, 1, 10), format!("{domain} doesn't take mail")));
    }
    if let Some(us) = records.iter().filter(|(_, n)| name(n) == name(ours)).map(|(p, _)| *p).min() {
        records.retain(|(p, _)| *p < us);
        if records.is_empty() {
            return Err(Reply::new(554, (5, 4, 6), format!("{domain}'s mail comes here, but isn't ours")));
        }
    }
    let shuffled = |n: &str| {
        let h = n.bytes().fold(seed ^ 0xcbf2_9ce4_8422_2325, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3));
        // Mixed again (as SplitMix64 ends), so short names' order follows the seed.
        let h = (h ^ h >> 30).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        (h ^ h >> 27).wrapping_mul(0x94d0_49bb_1331_11eb) >> 1
    };
    records.sort_by_key(|(p, n)| (*p, shuffled(n)));
    let mut out: Vec<String> = Vec::new();
    for (_, n) in records {
        let n = name(&n);
        if !out.contains(&n) {
            out.push(n);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn servers_in_order() {
        let mx = |r: &[(u16, &str)]| MxAnswer::Records(r.iter().map(|(p, n)| (*p, n.to_string())).collect());
        let go = |m| servers("Example.com", m, "us.test", 1);
        assert_eq!(go(mx(&[])), Ok(vec!["example.com".into()]));
        assert_eq!(go(mx(&[(20, "B."), (10, "a.")])), Ok(vec!["a".into(), "b".into()]));
        assert_eq!(go(mx(&[(0, ".")])).unwrap_err().status, Some((5, 1, 10)));
        assert!(go(MxAnswer::NoDomain).unwrap_err().is_permanent());
        assert!(!go(MxAnswer::Failed("timed out".into())).unwrap_err().is_permanent());
        assert_eq!(go(mx(&[(10, "a"), (20, "US.test."), (20, "b"), (30, "c")])), Ok(vec!["a".into()]));
        assert!(go(mx(&[(10, "us.test")])).is_err());
        let orders: std::collections::BTreeSet<_> = (0..50).map(|s| servers("x", mx(&[(1, "a"), (1, "b"), (1, "c")]), "us", s).unwrap()).collect();
        assert_eq!(orders.len(), 6, "equals in every order");
    }
}
