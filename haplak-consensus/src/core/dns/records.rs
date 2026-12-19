//! Records an application adds to the cluster's zone: MX, TXT and SRV, beside
//! the generated ones of [`super::zone`].
//!
//! The application derives them from its replicated state, so every node gives
//! its own DNS server the same set (see `NodeHandle::set_records`), and nothing
//! is sent between peers.

use super::wire::{Name, RData, Record};
use std::collections::BTreeMap;

/// A record an application serves in the cluster's zone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppRecord {
    /// Relative to the zone (`_dmarc.example.com` for
    /// `_dmarc.example.com.cluster.example.net`); empty for the zone itself.
    pub name: String,
    /// In seconds.
    pub ttl: u32,
    pub data: AppData,
}

/// What an [`AppRecord`] says. Targets are whole names, in or out of the zone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AppData {
    Mx { preference: u16, exchange: String },
    /// Text of any length: it's cut into the 255-byte strings DNS allows, which
    /// readers of SPF, DKIM and the like join again.
    Txt(String),
    Srv { priority: u16, weight: u16, port: u16, target: String },
}

impl AppRecord {
    pub fn mx(name: &str, ttl: u32, preference: u16, exchange: &str) -> AppRecord {
        AppRecord { name: name.into(), ttl, data: AppData::Mx { preference, exchange: exchange.into() } }
    }

    pub fn txt(name: &str, ttl: u32, text: &str) -> AppRecord {
        AppRecord { name: name.into(), ttl, data: AppData::Txt(text.into()) }
    }

    pub fn srv(name: &str, ttl: u32, port: u16, target: &str) -> AppRecord {
        AppRecord { name: name.into(), ttl, data: AppData::Srv { priority: 0, weight: 1, port, target: target.into() } }
    }
}

/// Application records by owner, ready to answer from.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RecordSet {
    /// Keyed by the owner's labels, lower-cased and from the right, so that
    /// the names below a name follow it.
    by_owner: BTreeMap<Vec<Vec<u8>>, Vec<(u32, RData)>>,
}

fn key(name: &Name) -> Vec<Vec<u8>> {
    name.labels().iter().rev().map(|l| l.to_ascii_lowercase()).collect()
}

impl RecordSet {
    /// The records of the zone at `apex`, refusing any that DNS couldn't serve.
    pub fn new(apex: &Name, records: &[AppRecord]) -> Result<RecordSet, String> {
        let mut by_owner: BTreeMap<_, Vec<(u32, RData)>> = BTreeMap::new();
        for r in records {
            let err = |e: String| format!("record {:?}: {e}", r.name);
            let owner = apex.child(Name::parse(&r.name).map_err(err)?.labels()).map_err(err)?;
            if r.ttl > i32::MAX as u32 {
                return Err(err(format!("its TTL must be at most {}", i32::MAX)));
            }
            let data = match &r.data {
                AppData::Mx { preference, exchange } => RData::Mx { preference: *preference, exchange: Name::parse(exchange).map_err(err)? },
                AppData::Srv { priority, weight, port, target } => {
                    RData::Srv { priority: *priority, weight: *weight, port: *port, target: Name::parse(target).map_err(err)? }
                }
                AppData::Txt(text) if text.len() > MAX_TXT => return Err(err(format!("its text has {} bytes; at most {MAX_TXT} are allowed", text.len()))),
                AppData::Txt(text) if text.is_empty() => RData::Txt(vec![Vec::new()]),
                AppData::Txt(text) => RData::Txt(text.as_bytes().chunks(255).map(<[u8]>::to_vec).collect()),
            };
            let at = by_owner.entry(key(&owner)).or_default();
            if !at.iter().any(|(_, d)| *d == data) {
                at.push((r.ttl, data));
            }
        }
        Ok(RecordSet { by_owner })
    }

    pub fn is_empty(&self) -> bool {
        self.by_owner.is_empty()
    }

    /// The records of `owner`, named as it was asked for.
    pub fn of(&self, owner: &Name) -> impl Iterator<Item = Record> {
        self.by_owner.get(&key(owner)).into_iter().flatten().map(|(ttl, data)| Record::new(owner.clone(), *ttl, data.clone()))
    }

    /// Whether any record's name lies below `owner`.
    pub fn any_below(&self, owner: &Name) -> bool {
        let k = key(owner);
        self.by_owner.range(k.clone()..).find(|(o, _)| **o != k).is_some_and(|(o, _)| o.starts_with(&k))
    }
}

/// The longest text of one record: far more than any use of TXT needs, and
/// far less than a DNS message over TCP holds.
pub const MAX_TXT: usize = 8192;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_records_by_name_and_knows_the_names_above_them() {
        let apex = Name::parse("mail.example.com").unwrap();
        let long = "k".repeat(400);
        let set = RecordSet::new(
            &apex,
            &[
                AppRecord::mx("", 300, 10, "mx.mail.example.com"),
                AppRecord::txt("_dmarc.example.org", 300, "v=DMARC1; p=none"),
                AppRecord::txt("_dmarc.example.org", 300, "v=DMARC1; p=none"),
                AppRecord::txt("k1._domainkey.example.org", 300, &long),
            ],
        )
        .unwrap();
        let of = |n: &str| set.of(&Name::parse(n).unwrap()).map(|r| r.data).collect::<Vec<_>>();
        assert_eq!(of("MAIL.example.com").len(), 1);
        assert_eq!(of("_DMARC.Example.org.mail.example.com"), [RData::Txt(vec![b"v=DMARC1; p=none".to_vec()])], "a repeat is served once");
        let RData::Txt(parts) = &of("k1._domainkey.example.org.mail.example.com")[0] else { panic!() };
        assert_eq!(parts.iter().map(Vec::len).collect::<Vec<_>>(), [255, 145]);
        assert_eq!(parts.concat(), long.as_bytes());
        let below = |n: &str| set.any_below(&Name::parse(n).unwrap());
        assert!(below("mail.example.com") && below("example.org.mail.example.com") && below("org.mail.example.com"));
        assert!(!below("_dmarc.example.org.mail.example.com") && !below("rg.mail.example.com") && !below("net.mail.example.com"));
    }

    #[test]
    fn refuses_what_dns_cannot_serve() {
        let apex = Name::parse("mail.example.com").unwrap();
        let one = |r: AppRecord| RecordSet::new(&apex, &[r]).map(|_| ());
        assert!(one(AppRecord::txt("a..b", 5, "x")).unwrap_err().contains("a..b"));
        assert!(one(AppRecord::mx("a", 5, 1, &"x".repeat(70))).is_err());
        assert!(one(AppRecord::txt("a", u32::MAX, "x")).unwrap_err().contains("TTL"));
        assert!(one(AppRecord::txt("a", 5, &"x".repeat(MAX_TXT + 1))).is_err());
        assert!(one(AppRecord::txt(&["abcdefgh"; 28].join("."), 5, "x")).is_err(), "too long with the zone");
    }
}
