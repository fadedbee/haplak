//! The cluster's names, and the answer to every query about them.
//!
//! With the default names, in the zone `cluster.example.com`:
//!
//! | Name | Answer |
//! |---|---|
//! | `cluster.example.com`, `www.cluster.example.com` | A/AAAA of every *functioning* node, nearest first (below) |
//! | `t1734459.live.cluster.example.com`: any one label under `live` but `_acme-challenge` | as the zone: a page moving to another node uses a name never asked for, which no cache can hold |
//! | `nodeN.cluster.example.com` | A/AAAA of node N, functioning or not |
//! | `leader.cluster.example.com` | CNAME to the leader's `nodeN` name, with its A/AAAA; SERVFAIL if the leader is not functioning |
//! | `cluster.example.com` NS | every node's `nodeN` name, with glue |
//! | `cluster.example.com` SOA | the zone's SOA, naming the answering node as primary |
//! | any name the application gives MX, TXT or SRV records (see [`super::records`]) | those records |
//! | any name with short-lived TXT records (see [`crate::core::txt`]) | those records, e.g. `_acme-challenge.www` |
//!
//! `live` itself exists, with no records, so that no resolver concludes from it that nothing
//! lies below; it is reserved, like the leader's name.
//!
//! Any other name in the zone is NXDOMAIN, unless such a record lies below
//! it (it is then an empty non-terminal, which exists).  A known name asked
//! for a type it does not have gets an empty answer (both with the SOA, for
//! negative caching), and a name outside the zone is REFUSED.
//!
//! The zone, its aliases and `*.live` list the answering node first, as it should be
//! the nearest to the visitor whose resolver asked it, then the others by the
//! round trip it measures to each (those not yet measured last, by id).  A
//! node that can't serve, or is stopping, lists itself last.  One without a
//! majority lists every node, those it can't hear first: those it can hear
//! are cut off with it.  It never answers with an error, so a cluster that is
//! wholly down still resolves, and pages can return to it.
//!
//! Pure: the caller supplies a [`View`] of which nodes are functioning,
//! which leads and which records are live, taken afresh for each query.

use super::records::RecordSet;
use super::wire::{
    peek_header, Edns, Header, Message, Name, RData, Record, Soa, BADVERS, CLASS_ANY, CLASS_IN, FORMERR, NOTIMP, NXDOMAIN,
    REFUSED, SERVFAIL, TYPE_A, TYPE_AAAA, TYPE_ANY, TYPE_AXFR, TYPE_CNAME, TYPE_IXFR, TYPE_NS, TYPE_SOA, TYPE_TXT, UDP_LIMIT,
};
use crate::core::types::NodeId;
use std::net::IpAddr;
use std::sync::Arc;

/// The UDP payload size offered to EDNS clients (the DNS flag day 2020 value).
pub const EDNS_UDP: usize = 1232;
/// The node-name template's placeholder for the node id.
pub const ID_PLACEHOLDER: &str = "{id}";

/// The answering node's view of the cluster.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct View {
    /// By node id: heard from recently.  The answering node counts as
    /// functioning whatever this says.
    pub functioning: Vec<bool>,
    /// By node id: the round trip to each, in µs (`None`: not measured, or
    /// the answering node itself).
    pub rtt_us: Vec<Option<u64>>,
    /// Whether the answering node can serve: false while it can't (its
    /// application says so) or is stopping.
    pub serves: bool,
    /// The leader of the answering node's first undecided slot.
    pub leader: NodeId,
    /// Live TXT records: owner and value (those outside the zone are never
    /// served).
    pub txt: Vec<(Name, String)>,
    /// The application's own records.
    pub records: Arc<RecordSet>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transport {
    Udp,
    Tcp,
}

/// What a [`Zone`] is built from (the names relative to the zone).
#[derive(Clone, Debug)]
pub struct ZoneParams<'a> {
    pub zone: &'a str,
    /// Names answered like the zone itself (A/AAAA only), e.g. `www`.
    pub aliases: &'a [String],
    /// One label containing `{id}`, e.g. `node{id}`.
    pub node_name: &'a str,
    pub leader_name: &'a str,
    /// The SOA's mailbox, e.g. `hostmaster` for hostmaster@zone.
    pub hostmaster: &'a str,
    /// Every node's addresses, by id.
    pub addrs: Vec<Vec<IpAddr>>,
    /// Each node's name besides its node name (one label, e.g. `f00`), by
    /// id; answered like the node name.  May be shorter than `addrs`.
    pub names: Vec<Option<String>>,
    /// The answering node.
    pub me: NodeId,
    /// TTL of the answers that follow the cluster's state (zone, aliases,
    /// leader), of the SOA, and of negative answers.
    pub ttl: u32,
    /// TTL of the node names and the NS records.
    pub node_ttl: u32,
}

#[derive(Clone, Debug)]
pub struct Zone {
    apex: Name,
    /// Lower-cased, relative to the apex.
    aliases: Vec<Vec<Vec<u8>>>,
    leader: Vec<Vec<u8>>,
    node_prefix: Vec<u8>,
    node_suffix: Vec<u8>,
    /// Lower-cased, by node id.
    names: Vec<Option<Vec<u8>>>,
    soa: Soa,
    addrs: Vec<Vec<IpAddr>>,
    me: NodeId,
    ttl: u32,
    node_ttl: u32,
}

/// What a name in the zone refers to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Target {
    Apex,
    Alias,
    /// A name under [`LIVE`]: answered as the zone.
    Live,
    /// [`LIVE`] itself: it exists, with nothing of its own.
    LiveParent,
    Leader,
    Node(NodeId),
    Missing,
}

/// A relative name, lower-cased, made only of letters, digits, `-` and `_`.
fn relative(what: &str, text: &str) -> Result<Vec<Vec<u8>>, String> {
    let name = Name::parse(text).map_err(|e| format!("{what}: {e}"))?;
    if name.is_root() {
        return Err(format!("{what} must not be empty"));
    }
    let ok = |l: &Vec<u8>| l.iter().all(|b| b.is_ascii_alphanumeric() || *b == b'-' || *b == b'_');
    if !name.labels().iter().all(ok) {
        return Err(format!("{what} {text:?} may only contain letters, digits, '-', '_' and dots"));
    }
    Ok(name.labels().iter().map(|l| l.to_ascii_lowercase()).collect())
}

const MAX_TTL: u32 = i32::MAX as u32;

/// The label under which every name is answered as the zone (`t1734459.live.<zone>`), for
/// pages moving to another node (`haplak-view`'s `app.js`): reserved.
pub const LIVE: &str = "live";

impl Zone {
    pub fn new(p: ZoneParams) -> Result<Zone, String> {
        let apex = Name::from_labels(relative("the zone", p.zone)?)?;
        let n = p.addrs.len();
        if (p.me as usize) >= n {
            return Err(format!("node {} is not one of the {n} nodes", p.me));
        }
        if p.ttl > MAX_TTL || p.node_ttl > MAX_TTL {
            return Err(format!("TTLs must be at most {MAX_TTL}"));
        }
        let (prefix, suffix) = match p.node_name.split_once(ID_PLACEHOLDER) {
            Some((a, b)) if !b.contains(ID_PLACEHOLDER) => (a, b),
            _ => return Err(format!("the node name {:?} must contain {ID_PLACEHOLDER} exactly once", p.node_name)),
        };
        let example = format!("{prefix}{}{suffix}", n.saturating_sub(1));
        match relative("the node name", &example)?.as_slice() {
            [_] => {}
            _ => return Err(format!("the node name {:?} must be a single label (no dots)", p.node_name)),
        }
        let leader = relative("the leader name", p.leader_name)?;
        let aliases = p.aliases.iter().map(|a| relative("an alias", a)).collect::<Result<Vec<_>, _>>()?;
        let mut zone = Zone {
            apex: apex.clone(),
            aliases: Vec::new(),
            leader: Vec::new(),
            node_prefix: prefix.to_ascii_lowercase().into_bytes(),
            node_suffix: suffix.to_ascii_lowercase().into_bytes(),
            names: Vec::new(),
            soa: Soa { mname: Name::root(), rname: Name::root(), serial: 1, refresh: 3600, retry: 600, expire: 86_400, minimum: p.ttl },
            addrs: p.addrs,
            me: p.me,
            ttl: p.ttl,
            node_ttl: p.node_ttl,
        };
        // Every special name must be distinct, and none may look like a node name.
        let mut seen: Vec<&Vec<Vec<u8>>> = Vec::new();
        for (what, rel) in std::iter::once(("the leader name", &leader)).chain(aliases.iter().map(|a| ("an alias", a))) {
            if seen.contains(&rel) {
                return Err(format!("{what} {:?} is used twice", Name::from_labels(rel.clone())?.to_string()));
            }
            if zone.classify(rel) != Target::Missing {
                return Err(format!("{what} {:?} clashes with the node names", Name::from_labels(rel.clone())?.to_string()));
            }
            seen.push(rel);
        }
        for (id, ips) in zone.addrs.iter().enumerate() {
            if ips.is_empty() {
                return Err(format!("node {id} has no address to serve"));
            }
        }
        zone.soa.mname = zone.node_name(p.me);
        zone.soa.rname = apex.child(&relative("the hostmaster", p.hostmaster)?)?;
        zone.leader = leader;
        zone.aliases = aliases;
        // Node names last, so they are checked against everything else.
        let mut names = Vec::new();
        for (id, name) in p.names.iter().enumerate().take(n) {
            let Some(name) = name else {
                names.push(None);
                continue;
            };
            let label = match relative("a node's name", name)?.as_slice() {
                [label] => label.clone(),
                _ => return Err(format!("node {id}'s name {name:?} must be a single label (no dots)")),
            };
            if zone.classify(std::slice::from_ref(&label)) != Target::Missing || names.contains(&Some(label.clone())) {
                return Err(format!("node {id}'s name {name:?} clashes with another name in the zone"));
            }
            names.push(Some(label));
        }
        zone.names = names;
        Ok(zone)
    }

    pub fn apex(&self) -> &Name {
        &self.apex
    }

    pub fn nodes(&self) -> usize {
        self.addrs.len()
    }

    /// The name of node `id`, e.g. `node3.cluster.example.com`.
    pub fn node_name(&self, id: NodeId) -> Name {
        let mut label = self.node_prefix.clone();
        label.extend_from_slice(id.to_string().as_bytes());
        label.extend_from_slice(&self.node_suffix);
        self.apex.child(&[label]).expect("checked when the zone was built")
    }

    fn classify(&self, rel: &[Vec<u8>]) -> Target {
        let rel: Vec<Vec<u8>> = rel.iter().map(|l| l.to_ascii_lowercase()).collect();
        if rel.is_empty() {
            return Target::Apex;
        }
        if rel == self.leader {
            return Target::Leader;
        }
        match rel.as_slice() {
            [l] if l == LIVE.as_bytes() => return Target::LiveParent,
            [first, l] if l == LIVE.as_bytes() && !first.starts_with(b"_") => return Target::Live,
            _ => {}
        }
        if self.aliases.contains(&rel) {
            return Target::Alias;
        }
        if let [label] = rel.as_slice()
            && let Some(id) = self.names.iter().position(|n| n.as_ref() == Some(label))
        {
            return Target::Node(id as NodeId);
        }
        if let [label] = rel.as_slice()
            && let Some(digits) = label.strip_prefix(self.node_prefix.as_slice()).and_then(|l| l.strip_suffix(self.node_suffix.as_slice()))
            && !digits.is_empty()
            && digits.iter().all(u8::is_ascii_digit)
            && (digits.len() == 1 || digits[0] != b'0')
            && let Ok(id) = std::str::from_utf8(digits).expect("ASCII digits").parse::<NodeId>()
            && (id as usize) < self.addrs.len()
        {
            return Target::Node(id);
        }
        Target::Missing
    }

    /// Answers a query arriving over `transport`: the encoded response, or
    /// `None` when the message deserves none (it is itself a response, or
    /// too short to have a header).
    pub fn respond(&self, bytes: &[u8], view: &View, transport: Transport) -> Option<Vec<u8>> {
        let query = match Message::parse(bytes) {
            Ok(q) => q,
            Err(_) => {
                let h = peek_header(bytes)?;
                if h.qr {
                    return None;
                }
                let mut r = Message { header: Header { id: h.id, qr: true, opcode: h.opcode, rd: h.rd, ..Header::default() }, ..Message::default() };
                r.set_rcode(FORMERR);
                return Some(r.encode());
            }
        };
        if query.header.qr {
            return None;
        }
        let response = self.answer(&query, view);
        let limit = match transport {
            Transport::Tcp => u16::MAX as usize,
            Transport::Udp => query.edns.map_or(UDP_LIMIT, |e| (e.udp_size as usize).clamp(UDP_LIMIT, EDNS_UDP)),
        };
        let bytes = response.encode();
        if bytes.len() <= limit {
            return Some(bytes);
        }
        // Too big: send the question only, and the client retries over TCP.
        let mut truncated = response;
        truncated.header.tc = true;
        truncated.answers.clear();
        truncated.authority.clear();
        truncated.additional.clear();
        Some(truncated.encode())
    }

    /// The response to a parsed query.
    pub fn answer(&self, q: &Message, view: &View) -> Message {
        let mut r = Message {
            header: Header { id: q.header.id, qr: true, opcode: q.header.opcode, rd: q.header.rd, cd: q.header.cd, ..Header::default() },
            questions: q.questions.clone(),
            edns: q.edns.map(|_| Edns { udp_size: EDNS_UDP as u16, ext_rcode: 0, version: 0, dnssec_ok: false }),
            ..Message::default()
        };
        if q.header.opcode != 0 {
            r.set_rcode(NOTIMP);
            return r;
        }
        if q.questions.len() != 1 {
            r.set_rcode(FORMERR);
            return r;
        }
        if q.edns.is_some_and(|e| e.version != 0) {
            r.set_rcode(BADVERS);
            return r;
        }
        let question = &q.questions[0];
        let qtype = question.qtype;
        let Some(rel) = question.name.strip_suffix(&self.apex) else {
            r.set_rcode(REFUSED);
            return r;
        };
        if !matches!(question.qclass, CLASS_IN | CLASS_ANY) || matches!(qtype, TYPE_AXFR | TYPE_IXFR) {
            r.set_rcode(REFUSED);
            return r;
        }
        let owner = &question.name;
        let functioning = |id: NodeId| id == self.me || view.functioning.get(id as usize).copied().unwrap_or(false);
        let txt: Vec<&str> = view.txt.iter().filter(|(n, _)| n.eq_ignore_case(owner)).map(|(_, v)| v.as_str()).collect();
        let below = || view.txt.iter().any(|(n, _)| n.strip_suffix(owner).is_some_and(|rel| !rel.is_empty())) || view.records.any_below(owner);
        // A CNAME owner has no other records, so the leader's name has none.
        let app: Vec<Record> = view.records.of(owner).collect();
        let target = self.classify(rel);
        match target {
            Target::Apex => {
                r.answers.extend(self.addresses(owner, &self.order(view), qtype, self.ttl));
                if matches!(qtype, TYPE_NS | TYPE_ANY) {
                    let all: Vec<NodeId> = (0..self.nodes() as NodeId).collect();
                    for &id in &all {
                        r.answers.push(Record::new(owner.clone(), self.node_ttl, RData::Ns(self.node_name(id))));
                    }
                    if qtype == TYPE_NS {
                        for &id in &all {
                            r.additional.extend(self.addresses(&self.node_name(id), &[id], TYPE_ANY, self.node_ttl));
                        }
                    }
                }
                if matches!(qtype, TYPE_SOA | TYPE_ANY) {
                    r.answers.push(self.soa());
                }
            }
            Target::Alias | Target::Live => r.answers.extend(self.addresses(owner, &self.order(view), qtype, self.ttl)),
            Target::LiveParent => {}
            Target::Node(id) => r.answers.extend(self.addresses(owner, &[id], qtype, self.node_ttl)),
            Target::Leader => {
                if !functioning(view.leader) || view.leader as usize >= self.nodes() {
                    r.set_rcode(SERVFAIL);
                    return r;
                }
                let target = self.node_name(view.leader);
                r.answers.push(Record::new(owner.clone(), self.ttl, RData::Cname(target.clone())));
                if qtype != TYPE_CNAME {
                    r.answers.extend(self.addresses(&target, &[view.leader], qtype, self.node_ttl));
                }
            }
            Target::Missing if txt.is_empty() && app.is_empty() && !below() => {
                r.header.aa = true;
                r.set_rcode(NXDOMAIN);
                r.authority.push(self.soa());
                return r;
            }
            Target::Missing => {}
        }
        if target != Target::Leader {
            r.answers.extend(app.into_iter().filter(|a| qtype == TYPE_ANY || a.data.rtype() == qtype));
        }
        if matches!(qtype, TYPE_TXT | TYPE_ANY) && target != Target::Leader {
            r.answers.extend(txt.iter().map(|v| Record::new(owner.clone(), self.ttl, RData::Txt(vec![v.as_bytes().to_vec()]))));
        }
        r.header.aa = true;
        if !r.answers.iter().any(|a| qtype == TYPE_ANY || a.data.rtype() == qtype) {
            // NODATA: the name exists, but has nothing of this type.
            r.authority.push(self.soa());
        }
        r
    }

    /// The nodes the zone, its aliases and `*.live` name, in order: this node, then the
    /// other functioning nodes by round trip; this node last if it can't
    /// serve; and, without a majority, every node, those it can't hear first.
    pub fn order(&self, view: &View) -> Vec<NodeId> {
        let me = self.me;
        let heard = |id: NodeId| id == me || view.functioning.get(id as usize).copied().unwrap_or(false);
        let near = |ids: &mut Vec<NodeId>| ids.sort_by_key(|&id| (view.rtt_us.get(id as usize).copied().flatten().is_none(), view.rtt_us.get(id as usize).copied().flatten(), id));
        let others = |hear: bool| {
            let mut ids: Vec<NodeId> = (0..self.nodes() as NodeId).filter(|&id| id != me && heard(id) == hear).collect();
            near(&mut ids);
            ids
        };
        let majority = (0..self.nodes() as NodeId).filter(|&id| heard(id)).count() * 2 > self.nodes();
        if !majority {
            return [others(false), others(true), vec![me]].concat();
        }
        if view.serves { [vec![me], others(true)].concat() } else { [others(true), vec![me]].concat() }
    }

    fn soa(&self) -> Record {
        Record::new(self.apex.clone(), self.ttl, RData::Soa(self.soa.clone()))
    }

    /// A and/or AAAA records (as `qtype` asks) for the addresses of `ids`.
    fn addresses(&self, owner: &Name, ids: &[NodeId], qtype: u16, ttl: u32) -> Vec<Record> {
        let (a, aaaa) = (matches!(qtype, TYPE_A | TYPE_ANY), matches!(qtype, TYPE_AAAA | TYPE_ANY));
        ids.iter()
            .flat_map(|&id| &self.addrs[id as usize])
            .filter_map(|ip| match ip {
                IpAddr::V4(v4) if a => Some(RData::A(*v4)),
                IpAddr::V6(v6) if aaaa => Some(RData::Aaaa(*v6)),
                _ => None,
            })
            .map(|data| Record::new(owner.clone(), ttl, data))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::dns::wire::{NOERROR, TYPE_OPT};

    fn zone(me: NodeId) -> Zone {
        let addrs = (0..3).map(|i| vec![format!("192.0.2.{}", 10 + i).parse().unwrap(), format!("2001:db8::{}", 10 + i).parse().unwrap()]).collect();
        Zone::new(ZoneParams {
            zone: "cluster.example.com",
            aliases: &["www".to_string()],
            node_name: "node{id}",
            leader_name: "leader",
            hostmaster: "hostmaster",
            addrs,
            names: vec![None, Some("F00".into())],
            me,
            ttl: 5,
            node_ttl: 300,
        })
        .unwrap()
    }

    /// Node 1 is down; node 2 leads.
    fn view() -> View {
        View { functioning: vec![true, false, true], rtt_us: vec![None; 3], serves: true, leader: 2, txt: Vec::new(), records: Arc::default() }
    }

    fn ask(z: &Zone, v: &View, name: &str, qtype: u16) -> Message {
        z.answer(&Message::query(42, Name::parse(name).unwrap(), qtype), v)
    }

    fn data(rs: &[Record]) -> Vec<String> {
        rs.iter()
            .map(|r| match &r.data {
                RData::A(ip) => format!("{} A {ip}", r.name),
                RData::Aaaa(ip) => format!("{} AAAA {ip}", r.name),
                RData::Cname(n) => format!("{} CNAME {n}", r.name),
                RData::Ns(n) => format!("{} NS {n}", r.name),
                RData::Soa(s) => format!("{} SOA {} {}", r.name, s.mname, s.rname),
                RData::Txt(t) => format!("{} TXT {}", r.name, t.iter().map(|s| String::from_utf8_lossy(s)).collect::<Vec<_>>().join(" ")),
                RData::Mx { preference, exchange } => format!("{} MX {preference} {exchange}", r.name),
                RData::Srv { priority, weight, port, target } => format!("{} SRV {priority} {weight} {port} {target}", r.name),
                RData::Other { rtype, .. } => format!("{} TYPE{rtype}", r.name),
            })
            .collect()
    }

    #[test]
    fn the_zone_and_its_aliases_list_functioning_nodes() {
        let z = zone(0);
        let r = ask(&z, &view(), "cluster.example.com", TYPE_A);
        assert_eq!((r.rcode(), r.header.aa), (NOERROR, true));
        assert_eq!(data(&r.answers), ["cluster.example.com A 192.0.2.10", "cluster.example.com A 192.0.2.12"]);
        let r = ask(&z, &view(), "WWW.Cluster.Example.Com", TYPE_AAAA);
        assert_eq!(data(&r.answers), ["WWW.Cluster.Example.Com AAAA 2001:db8::10", "WWW.Cluster.Example.Com AAAA 2001:db8::12"]);
        // A node that has heard of no one has no majority: it names every node, itself last.
        let lonely = View { functioning: vec![false; 3], leader: 0, ..view() };
        assert_eq!(data(&ask(&zone(1), &lonely, "cluster.example.com", TYPE_A).answers), ["cluster.example.com A 192.0.2.10", "cluster.example.com A 192.0.2.12", "cluster.example.com A 192.0.2.11"]);
    }

    #[test]
    fn any_name_under_live_answers_as_the_zone() {
        let z = zone(0);
        let r = ask(&z, &view(), "t1734459.live.cluster.example.com", TYPE_A);
        assert_eq!((r.rcode(), r.header.aa), (NOERROR, true));
        assert_eq!(data(&r.answers), ["t1734459.live.cluster.example.com A 192.0.2.10", "t1734459.live.cluster.example.com A 192.0.2.12"]);
        assert_eq!(data(&ask(&z, &view(), "T9.LIVE.cluster.example.com", TYPE_AAAA).answers).len(), 2);
        // `live` exists (so no resolver concludes that nothing lies below it), with no records.
        let r = ask(&z, &view(), "live.cluster.example.com", TYPE_A);
        assert_eq!((r.rcode(), r.answers.len(), r.authority.len()), (NOERROR, 0, 1));
        // One label only, as a certificate's wildcard covers.
        assert_eq!(ask(&z, &view(), "a.b.live.cluster.example.com", TYPE_A).rcode(), NXDOMAIN);
        // The wildcard certificate's challenge is a TXT record, not an address.
        let rec = |n: &str, v: &str| (Name::parse(n).unwrap(), v.to_string());
        let v = View { txt: vec![rec("_acme-challenge.live.cluster.example.com", "token")], ..view() };
        assert_eq!(data(&ask(&z, &v, "_acme-challenge.live.cluster.example.com", TYPE_TXT).answers), ["_acme-challenge.live.cluster.example.com TXT token"]);
        assert!(ask(&z, &v, "_acme-challenge.live.cluster.example.com", TYPE_A).answers.is_empty());
        // `live` is reserved.
        let with = |aliases: &[String], names: Vec<Option<String>>| {
            let addrs = (0..3).map(|i| vec![format!("192.0.2.{i}").parse().unwrap()]).collect();
            Zone::new(ZoneParams { zone: "c.example", aliases, node_name: "node{id}", leader_name: "leader", hostmaster: "h", addrs, names, me: 0, ttl: 5, node_ttl: 5 })
        };
        for alias in ["live", "shop.live"] {
            assert!(with(&[alias.to_string()], Vec::new()).unwrap_err().contains("clashes"), "{alias}");
        }
        assert!(with(&[], vec![Some("live".into())]).unwrap_err().contains("clashes"));
    }

    #[test]
    fn the_answering_node_comes_first_then_the_nearest() {
        let five = |me: NodeId| {
            let addrs = (0..5).map(|i| vec![format!("192.0.2.{i}").parse().unwrap()]).collect();
            Zone::new(ZoneParams { zone: "c.example", aliases: &["www".to_string()], node_name: "node{id}", leader_name: "leader", hostmaster: "h", addrs, names: Vec::new(), me, ttl: 5, node_ttl: 5 }).unwrap()
        };
        let all = View { functioning: vec![true; 5], rtt_us: vec![Some(900), Some(40_000), None, Some(300), None], ..view() };
        // Me, then by round trip, then those not measured by id.
        assert_eq!(five(2).order(&all), [2, 3, 0, 1, 4]);
        assert_eq!(five(0).order(&all), [0, 3, 1, 2, 4]);
        // The zone and its aliases answer in that order.
        let r = ask(&five(2), &all, "www.c.example", TYPE_A);
        assert_eq!(data(&r.answers), ["www.c.example A 192.0.2.2", "www.c.example A 192.0.2.3", "www.c.example A 192.0.2.0", "www.c.example A 192.0.2.1", "www.c.example A 192.0.2.4"]);
        // Only functioning nodes, while there's a majority.
        let some_down = View { functioning: vec![true, false, true, true, false], ..all.clone() };
        assert_eq!(five(2).order(&some_down), [2, 3, 0]);
        // A node that can't serve (or is stopping) lists itself last.
        assert_eq!(five(2).order(&View { serves: false, ..some_down.clone() }), [3, 0, 2]);
        // Without a majority: those it can't hear first (they may be the working majority),
        // then those cut off with it, then itself; serving or not.
        let cut_off = View { functioning: vec![false, false, true, true, false], ..all.clone() };
        assert_eq!(five(2).order(&cut_off), [0, 1, 4, 3, 2], "the unheard by round trip, then 3, cut off with it");
        let cut_off = View { functioning: vec![true, false, false, false, false], ..all.clone() };
        assert_eq!(five(2).order(&cut_off), [3, 1, 4, 0, 2]);
        assert_eq!(five(2).order(&View { serves: false, ..cut_off }), [3, 1, 4, 0, 2]);
        // A cluster of one is always a majority.
        let one = Zone::new(ZoneParams { zone: "c.example", aliases: &[], node_name: "node{id}", leader_name: "leader", hostmaster: "h", addrs: vec![vec!["192.0.2.1".parse().unwrap()]], names: Vec::new(), me: 0, ttl: 5, node_ttl: 5 }).unwrap();
        assert_eq!(one.order(&View { functioning: vec![false], rtt_us: vec![None], serves: false, ..view() }), [0]);
    }

    #[test]
    fn txt_records_are_served_and_their_ancestors_exist() {
        let z = zone(0);
        let rec = |n: &str, v: &str| (Name::parse(n).unwrap(), v.to_string());
        let v = View {
            txt: vec![
                rec("_acme-challenge.www.cluster.example.com", "from-0"),
                rec("_acme-challenge.www.cluster.example.com", "from-2"),
                rec("_acme-challenge.www.other.org.cluster.example.com", "cname-target"),
                rec("_acme-challenge.elsewhere.org", "never served"),
            ],
            ..view()
        };
        let r = ask(&z, &v, "_ACME-challenge.www.cluster.example.com", TYPE_TXT);
        assert_eq!((r.rcode(), r.header.aa), (NOERROR, true));
        assert_eq!(data(&r.answers), ["_ACME-challenge.www.cluster.example.com TXT from-0", "_ACME-challenge.www.cluster.example.com TXT from-2"]);
        let r = ask(&z, &v, "_acme-challenge.www.cluster.example.com", TYPE_A);
        assert_eq!((r.rcode(), r.answers.len(), r.authority.len()), (NOERROR, 0, 1), "NODATA, not NXDOMAIN");
        // Out-of-zone names are validated through a CNAME into the zone;
        // the names between it and the apex exist (for QNAME minimisation).
        let r = ask(&z, &v, "_acme-challenge.www.other.org.cluster.example.com", TYPE_TXT);
        assert_eq!(data(&r.answers), ["_acme-challenge.www.other.org.cluster.example.com TXT cname-target"]);
        for ent in ["www.other.org.cluster.example.com", "org.cluster.example.com"] {
            let r = ask(&z, &v, ent, TYPE_TXT);
            assert_eq!((r.rcode(), r.answers.len()), (NOERROR, 0), "{ent}");
        }
        assert_eq!(ask(&z, &v, "nothing.cluster.example.com", TYPE_TXT).rcode(), NXDOMAIN);
        assert_eq!(ask(&z, &v, "_acme-challenge.elsewhere.org", TYPE_TXT).rcode(), REFUSED);
        // Other names are unaffected; the leader's CNAME has no TXT.
        assert_eq!(ask(&z, &v, "www.cluster.example.com", TYPE_TXT).answers.len(), 0);
        let v = View { txt: vec![rec("leader.cluster.example.com", "x"), rec("node1.cluster.example.com", "n1")], ..view() };
        assert_eq!(data(&ask(&z, &v, "leader.cluster.example.com", TYPE_TXT).answers), ["leader.cluster.example.com CNAME node2.cluster.example.com"]);
        assert_eq!(data(&ask(&z, &v, "node1.cluster.example.com", TYPE_TXT).answers), ["node1.cluster.example.com TXT n1"]);
        // Over the wire, too.
        let bytes = z.respond(&Message::query(9, Name::parse("_acme-challenge.www.cluster.example.com").unwrap(), TYPE_TXT).encode(), &View { txt: vec![rec("_acme-challenge.www.cluster.example.com", "w")], ..view() }, Transport::Udp).unwrap();
        assert_eq!(data(&Message::parse(&bytes).unwrap().answers), ["_acme-challenge.www.cluster.example.com TXT w"]);
    }

    #[test]
    fn the_application_s_records_are_served_beside_the_generated_ones() {
        use crate::core::dns::records::AppRecord;
        use crate::core::dns::wire::{TYPE_MX, TYPE_SRV};
        let z = zone(0);
        let key = "p".repeat(600);
        let records = RecordSet::new(
            z.apex(),
            &[
                AppRecord::mx("", 300, 10, "www.cluster.example.com"),
                AppRecord::txt("", 300, "v=spf1 -all"),
                AppRecord::txt("node1", 300, "v=spf1 a -all"),
                AppRecord::txt("leader", 300, "never served"),
                AppRecord::txt("k1._domainkey.example.org", 300, &key),
                AppRecord::txt("k2._domainkey.example.org", 300, &key),
                AppRecord::txt("k2._domainkey.example.org", 300, &"q".repeat(600)),
                AppRecord::srv("_imaps._tcp", 300, 993, "cluster.example.com"),
            ],
        )
        .unwrap();
        let v = View { records: Arc::new(records), ..view() };
        assert_eq!(data(&ask(&z, &v, "cluster.example.com", TYPE_MX).answers), ["cluster.example.com MX 10 www.cluster.example.com"]);
        assert_eq!(data(&ask(&z, &v, "Cluster.example.com", TYPE_TXT).answers), ["Cluster.example.com TXT v=spf1 -all"]);
        assert_eq!(ask(&z, &v, "cluster.example.com", TYPE_A).answers.len(), 2, "addresses as before");
        assert_eq!(data(&ask(&z, &v, "node1.cluster.example.com", TYPE_TXT).answers), ["node1.cluster.example.com TXT v=spf1 a -all"]);
        assert_eq!(data(&ask(&z, &v, "_imaps._tcp.cluster.example.com", TYPE_SRV).answers), ["_imaps._tcp.cluster.example.com SRV 0 1 993 cluster.example.com"]);
        assert_eq!(data(&ask(&z, &v, "leader.cluster.example.com", TYPE_TXT).answers).len(), 1, "only its CNAME");
        // Names above a record exist; others don't.
        for ent in ["_tcp", "_domainkey.example.org", "org"] {
            let r = ask(&z, &v, &format!("{ent}.cluster.example.com"), TYPE_TXT);
            assert_eq!((r.rcode(), r.answers.len(), r.authority.len()), (NOERROR, 0, 1), "{ent}");
        }
        assert_eq!(ask(&z, &v, "k3._domainkey.example.org.cluster.example.com", TYPE_TXT).rcode(), NXDOMAIN);
        // A DKIM key is more than 512 bytes: cut short over UDP, whole with EDNS and over TCP.
        let mut q = Message::query(3, Name::parse("k1._domainkey.example.org.cluster.example.com").unwrap(), TYPE_TXT);
        let get = |q: &Message, t| Message::parse(&z.respond(&q.encode(), &v, t).unwrap()).unwrap();
        assert!(get(&q, Transport::Udp).header.tc);
        let whole = |m: &Message| matches!(&m.answers[0].data, RData::Txt(t) if t.concat() == key.as_bytes() && t.len() == 3);
        assert!(whole(&get(&q, Transport::Tcp)));
        q.edns = Some(Edns { udp_size: 1232, ext_rcode: 0, version: 0, dnssec_ok: false });
        assert!(whole(&get(&q, Transport::Udp)));
        // Two of them don't fit even with EDNS.
        q.questions[0].name = Name::parse("k2._domainkey.example.org.cluster.example.com").unwrap();
        assert!(get(&q, Transport::Udp).header.tc);
        assert_eq!(get(&q, Transport::Tcp).answers.len(), 2);
    }

    #[test]
    fn a_node_s_own_name_answers_like_its_node_name() {
        let z = zone(0);
        let r = ask(&z, &view(), "F00.cluster.example.com", TYPE_A);
        assert_eq!(data(&r.answers), ["F00.cluster.example.com A 192.0.2.11"], "node 1, though it is down");
        assert_eq!(data(&ask(&z, &view(), "f00.cluster.example.com", TYPE_AAAA).answers), ["f00.cluster.example.com AAAA 2001:db8::11"]);
        let named = |names: Vec<Option<String>>| {
            let addrs = (0..3).map(|i| vec![format!("192.0.2.{i}").parse().unwrap()]).collect();
            let aliases = ["www".to_string()];
            Zone::new(ZoneParams { zone: "c.example", aliases: &aliases, node_name: "node{id}", leader_name: "leader", hostmaster: "h", addrs, names, me: 0, ttl: 5, node_ttl: 5 })
        };
        let some = |n: &str| Some(n.to_string());
        assert!(named(vec![some("a"), some("b")]).is_ok());
        for clash in ["www", "leader", "node2", "WWW"] {
            assert!(named(vec![some(clash)]).unwrap_err().contains("clashes"), "{clash}");
        }
        assert!(named(vec![some("a"), some("A")]).unwrap_err().contains("clashes"), "twice");
        assert!(named(vec![some("a.b")]).unwrap_err().contains("single label"));
    }

    #[test]
    fn node_names_answer_whether_functioning_or_not() {
        let z = zone(0);
        let r = ask(&z, &view(), "node1.cluster.example.com", TYPE_A);
        assert_eq!(data(&r.answers), ["node1.cluster.example.com A 192.0.2.11"]);
        assert_eq!(r.answers[0].ttl, 300);
        for missing in ["node3.cluster.example.com", "node01.cluster.example.com", "node.cluster.example.com", "x.node1.cluster.example.com"] {
            let r = ask(&z, &view(), missing, TYPE_A);
            assert_eq!(r.rcode(), NXDOMAIN, "{missing}");
            assert_eq!(data(&r.authority), ["cluster.example.com SOA node0.cluster.example.com hostmaster.cluster.example.com"]);
        }
    }

    #[test]
    fn the_leader_is_a_cname_or_servfail() {
        let z = zone(0);
        let r = ask(&z, &view(), "leader.cluster.example.com", TYPE_A);
        assert_eq!(data(&r.answers), ["leader.cluster.example.com CNAME node2.cluster.example.com", "node2.cluster.example.com A 192.0.2.12"]);
        let r = ask(&z, &view(), "leader.cluster.example.com", TYPE_CNAME);
        assert_eq!(data(&r.answers), ["leader.cluster.example.com CNAME node2.cluster.example.com"]);
        // The leader's target has no MX: the CNAME, then an empty answer for the target.
        let r = ask(&z, &view(), "leader.cluster.example.com", 15);
        assert_eq!((r.rcode(), r.answers.len(), r.authority.len()), (NOERROR, 1, 1));
        let dead = View { leader: 1, ..view() };
        let r = ask(&z, &dead, "leader.cluster.example.com", TYPE_A);
        assert_eq!((r.rcode(), r.answers.len()), (SERVFAIL, 0));
    }

    #[test]
    fn the_apex_has_ns_and_soa_and_known_names_have_nodata() {
        let z = zone(2);
        let r = ask(&z, &view(), "cluster.example.com", TYPE_NS);
        assert_eq!(r.answers.len(), 3, "every node is a name server, functioning or not");
        assert_eq!(r.additional.len(), 6, "with glue for each");
        let r = ask(&z, &view(), "cluster.example.com", TYPE_SOA);
        assert_eq!(data(&r.answers), ["cluster.example.com SOA node2.cluster.example.com hostmaster.cluster.example.com"]);
        for name in ["www.cluster.example.com", "node0.cluster.example.com"] {
            let r = ask(&z, &view(), name, TYPE_SOA);
            assert_eq!((r.rcode(), r.answers.len(), r.authority.len()), (NOERROR, 0, 1), "{name}");
        }
        let r = ask(&z, &view(), "cluster.example.com", TYPE_ANY);
        assert_eq!(r.answers.len(), 4 + 3 + 1);
    }

    #[test]
    fn refuses_what_it_does_not_serve() {
        let z = zone(0);
        assert_eq!(ask(&z, &view(), "example.com", TYPE_A).rcode(), REFUSED);
        assert_eq!(ask(&z, &view(), "other.example.org", TYPE_A).rcode(), REFUSED);
        assert_eq!(ask(&z, &view(), "cluster.example.com", TYPE_AXFR).rcode(), REFUSED);
        let mut q = Message::query(1, Name::parse("cluster.example.com").unwrap(), TYPE_A);
        q.header.opcode = 2;
        assert_eq!(z.answer(&q, &view()).rcode(), NOTIMP);
        let mut q = Message::query(1, Name::parse("cluster.example.com").unwrap(), TYPE_A);
        q.edns = Some(Edns { udp_size: 4096, ext_rcode: 0, version: 1, dnssec_ok: false });
        assert_eq!(z.answer(&q, &view()).rcode(), BADVERS);
    }

    #[test]
    fn respond_handles_bytes_truncation_and_garbage() {
        let z = zone(0);
        let q = Message::query(9, Name::parse("cluster.example.com").unwrap(), TYPE_ANY).encode();
        let r = Message::parse(&z.respond(&q, &view(), Transport::Udp).unwrap()).unwrap();
        assert_eq!((r.header.id, r.header.qr, r.header.tc), (9, true, false));
        // Junk after a valid header gets FORMERR; a response, or a fragment, gets nothing.
        let mut junk = q[..12].to_vec();
        junk.push(0xff);
        assert_eq!(Message::parse(&z.respond(&junk, &view(), Transport::Udp).unwrap()).unwrap().rcode(), FORMERR);
        assert_eq!(z.respond(&r.encode(), &view(), Transport::Udp), None);
        assert_eq!(z.respond(&[1, 2, 3], &view(), Transport::Udp), None);
        // Many addresses overflow 512 bytes: truncated over UDP, whole over TCP or with EDNS.
        let addrs: Vec<Vec<IpAddr>> = (0..3).map(|i| (0..10).map(|k| format!("2001:db8::{i}:{k}").parse().unwrap()).collect()).collect();
        let big = Zone::new(ZoneParams { zone: "c.example", aliases: &[], node_name: "n{id}", leader_name: "l", hostmaster: "h", addrs, names: Vec::new(), me: 0, ttl: 5, node_ttl: 300 }).unwrap();
        let all = View { functioning: vec![true; 3], leader: 0, ..view() };
        let q = Message::query(1, Name::parse("c.example").unwrap(), TYPE_AAAA);
        let udp = Message::parse(&big.respond(&q.encode(), &all, Transport::Udp).unwrap()).unwrap();
        assert!(udp.header.tc && udp.answers.is_empty());
        let tcp = Message::parse(&big.respond(&q.encode(), &all, Transport::Tcp).unwrap()).unwrap();
        assert!(!tcp.header.tc && tcp.answers.len() == 30);
        let mut q = q;
        q.edns = Some(Edns { udp_size: 4096, ext_rcode: 0, version: 0, dnssec_ok: false });
        let bytes = big.respond(&q.encode(), &all, Transport::Udp).unwrap();
        assert!(bytes.len() > UDP_LIMIT && bytes.len() <= EDNS_UDP && Message::parse(&bytes).unwrap().answers.len() == 30);
        assert!(bytes.windows(2).any(|w| w == TYPE_OPT.to_be_bytes()), "the response carries an OPT record");
    }

    #[test]
    fn rejects_bad_configurations() {
        let addrs = || vec![vec!["192.0.2.1".parse().unwrap()]; 3];
        let make = |zone: &'static str, aliases: &[&str], node: &'static str, leader: &'static str| {
            let aliases: Vec<String> = aliases.iter().map(|s| s.to_string()).collect();
            Zone::new(ZoneParams { zone, aliases: &aliases, node_name: node, leader_name: leader, hostmaster: "hm", addrs: addrs(), names: Vec::new(), me: 0, ttl: 5, node_ttl: 5 })
        };
        assert!(make("c.example", &["www"], "node{id}", "leader").is_ok());
        assert!(make("c.example", &["www", "api.v1"], "srv-{id}-x", "lead").is_ok());
        assert!(make("", &[], "node{id}", "leader").is_err(), "empty zone");
        assert!(make("c.example", &[], "node", "leader").is_err(), "no {{id}}");
        assert!(make("c.example", &[], "{id}{id}", "leader").is_err(), "{{id}} twice");
        assert!(make("c.example", &[], "a.{id}", "leader").is_err(), "node name with a dot");
        assert!(make("c.example", &["leader"], "node{id}", "leader").is_err(), "alias equal to the leader");
        assert!(make("c.example", &["node2"], "node{id}", "leader").is_err(), "alias that is a node name");
        assert!(make("c.example", &["www", "WWW"], "node{id}", "leader").is_err(), "alias twice");
        assert!(make("c.example", &["a b"], "node{id}", "leader").is_err(), "bad characters");
        assert!(make("c.example", &["node5"], "node{id}", "leader").is_ok(), "only 3 nodes, so node5 is free");
    }
}
