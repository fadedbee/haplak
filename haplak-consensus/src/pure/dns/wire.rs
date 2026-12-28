//! DNS messages on the wire (RFC 1035, with EDNS(0) from RFC 6891): parsing
//! and encoding, for queries and responses alike.
//!
//! Only the record types this server deals in get structured data (A, AAAA,
//! NS, CNAME, SOA, TXT, MX and SRV); any other type is kept as raw bytes.  Names are
//! compressed when encoding.  Parsing never panics: anything malformed is an
//! `Err`.

use std::fmt;
use std::net::{Ipv4Addr, Ipv6Addr};

pub const TYPE_A: u16 = 1;
pub const TYPE_NS: u16 = 2;
pub const TYPE_CNAME: u16 = 5;
pub const TYPE_SOA: u16 = 6;
pub const TYPE_MX: u16 = 15;
pub const TYPE_TXT: u16 = 16;
pub const TYPE_AAAA: u16 = 28;
pub const TYPE_SRV: u16 = 33;
pub const TYPE_OPT: u16 = 41;
pub const TYPE_IXFR: u16 = 251;
pub const TYPE_AXFR: u16 = 252;
pub const TYPE_ANY: u16 = 255;

pub const CLASS_IN: u16 = 1;
pub const CLASS_ANY: u16 = 255;

pub const NOERROR: u16 = 0;
pub const FORMERR: u16 = 1;
pub const SERVFAIL: u16 = 2;
pub const NXDOMAIN: u16 = 3;
pub const NOTIMP: u16 = 4;
pub const REFUSED: u16 = 5;
/// Extended rcode (needs EDNS): the query's EDNS version is not supported.
pub const BADVERS: u16 = 16;

/// Largest UDP message a client without EDNS accepts.
pub const UDP_LIMIT: usize = 512;
/// Largest name on the wire, in bytes.
const MAX_NAME: usize = 255;
const MAX_LABEL: usize = 63;

/// A domain name, as a list of labels (without the root).  Comparisons that
/// matter for DNS ignore ASCII case; `==` does not.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Name {
    labels: Vec<Vec<u8>>,
}

impl Name {
    pub fn root() -> Name {
        Name::default()
    }

    /// A name from its labels, checking the lengths the wire format allows.
    pub fn from_labels(labels: Vec<Vec<u8>>) -> Result<Name, String> {
        if let Some(l) = labels.iter().find(|l| l.is_empty() || l.len() > MAX_LABEL) {
            return Err(format!("a label must have 1 to {MAX_LABEL} bytes, not {}", l.len()));
        }
        let name = Name { labels };
        if name.wire_len() > MAX_NAME {
            return Err(format!("a name must take at most {MAX_NAME} bytes, not {}", name.wire_len()));
        }
        Ok(name)
    }

    /// Parses `a.b.c` (a trailing dot is allowed; `""` and `"."` are the root).
    /// No escapes are understood.
    pub fn parse(text: &str) -> Result<Name, String> {
        let text = text.strip_suffix('.').unwrap_or(text);
        if text.is_empty() {
            return Ok(Name::root());
        }
        Name::from_labels(text.split('.').map(|l| l.as_bytes().to_vec()).collect()).map_err(|e| format!("{text:?}: {e}"))
    }

    pub fn labels(&self) -> &[Vec<u8>] {
        &self.labels
    }

    pub fn is_root(&self) -> bool {
        self.labels.is_empty()
    }

    /// Bytes the name takes on the wire, uncompressed.
    pub fn wire_len(&self) -> usize {
        self.labels.iter().map(|l| l.len() + 1).sum::<usize>() + 1
    }

    pub fn eq_ignore_case(&self, other: &Name) -> bool {
        self.labels.len() == other.labels.len() && self.labels.iter().zip(&other.labels).all(|(a, b)| a.eq_ignore_ascii_case(b))
    }

    /// The labels in front of `suffix`, if this name ends with it (ignoring case).
    pub fn strip_suffix(&self, suffix: &Name) -> Option<&[Vec<u8>]> {
        let k = self.labels.len().checked_sub(suffix.labels.len())?;
        self.labels[k..].iter().zip(&suffix.labels).all(|(a, b)| a.eq_ignore_ascii_case(b)).then(|| &self.labels[..k])
    }

    /// `labels` followed by this name.
    pub fn child(&self, labels: &[Vec<u8>]) -> Result<Name, String> {
        Name::from_labels(labels.iter().chain(&self.labels).cloned().collect())
    }
}

impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.labels.is_empty() {
            return f.write_str(".");
        }
        for (i, label) in self.labels.iter().enumerate() {
            if i > 0 {
                f.write_str(".")?;
            }
            for &b in label {
                match b {
                    b'.' | b'\\' => write!(f, "\\{}", b as char)?,
                    0x21..=0x7e => write!(f, "{}", b as char)?,
                    _ => write!(f, "\\{b:03}")?,
                }
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Header {
    pub id: u16,
    /// A response (not a query).
    pub qr: bool,
    pub opcode: u8,
    /// Authoritative answer.
    pub aa: bool,
    /// Truncated: retry over TCP.
    pub tc: bool,
    pub rd: bool,
    pub ra: bool,
    pub ad: bool,
    pub cd: bool,
    /// The low four bits of the rcode (the rest are in the EDNS record).
    pub rcode: u8,
}

impl Header {
    fn flags(&self) -> u16 {
        let bit = |b: bool, n: u16| (b as u16) << n;
        bit(self.qr, 15)
            | ((self.opcode & 0xf) as u16) << 11
            | bit(self.aa, 10)
            | bit(self.tc, 9)
            | bit(self.rd, 8)
            | bit(self.ra, 7)
            | bit(self.ad, 5)
            | bit(self.cd, 4)
            | (self.rcode & 0xf) as u16
    }

    fn from_flags(id: u16, f: u16) -> Header {
        let bit = |n: u16| f & (1 << n) != 0;
        Header {
            id,
            qr: bit(15),
            opcode: ((f >> 11) & 0xf) as u8,
            aa: bit(10),
            tc: bit(9),
            rd: bit(8),
            ra: bit(7),
            ad: bit(5),
            cd: bit(4),
            rcode: (f & 0xf) as u8,
        }
    }
}

/// The header of a message, if it is long enough to have one (for answering
/// a message that cannot be parsed in full).
pub fn peek_header(bytes: &[u8]) -> Option<Header> {
    let b = bytes.get(..4)?;
    Some(Header::from_flags(u16::from_be_bytes([b[0], b[1]]), u16::from_be_bytes([b[2], b[3]])))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Question {
    pub name: Name,
    pub qtype: u16,
    pub qclass: u16,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Soa {
    pub mname: Name,
    pub rname: Name,
    pub serial: u32,
    pub refresh: u32,
    pub retry: u32,
    pub expire: u32,
    pub minimum: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RData {
    A(Ipv4Addr),
    Aaaa(Ipv6Addr),
    Ns(Name),
    Cname(Name),
    Soa(Soa),
    /// Character-strings of at most 255 bytes each.
    Txt(Vec<Vec<u8>>),
    Mx { preference: u16, exchange: Name },
    Srv { priority: u16, weight: u16, port: u16, target: Name },
    /// Any other type, as raw bytes.
    Other { rtype: u16, bytes: Vec<u8> },
}

impl RData {
    pub fn rtype(&self) -> u16 {
        match self {
            RData::A(_) => TYPE_A,
            RData::Aaaa(_) => TYPE_AAAA,
            RData::Ns(_) => TYPE_NS,
            RData::Cname(_) => TYPE_CNAME,
            RData::Soa(_) => TYPE_SOA,
            RData::Txt(_) => TYPE_TXT,
            RData::Mx { .. } => TYPE_MX,
            RData::Srv { .. } => TYPE_SRV,
            RData::Other { rtype, .. } => *rtype,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    pub name: Name,
    pub class: u16,
    pub ttl: u32,
    pub data: RData,
}

impl Record {
    /// A record of class IN.
    pub fn new(name: Name, ttl: u32, data: RData) -> Record {
        Record { name, class: CLASS_IN, ttl, data }
    }
}

/// The EDNS(0) pseudo-record (OPT).  Options are skipped when parsing and
/// never sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Edns {
    /// Largest UDP payload the sender accepts.
    pub udp_size: u16,
    /// The high eight bits of the rcode.
    pub ext_rcode: u8,
    pub version: u8,
    pub dnssec_ok: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Message {
    pub header: Header,
    pub questions: Vec<Question>,
    pub answers: Vec<Record>,
    pub authority: Vec<Record>,
    /// Additional records, without the OPT record (that is `edns`).
    pub additional: Vec<Record>,
    pub edns: Option<Edns>,
}

impl Message {
    /// A query for `name` and `qtype` in class IN, without EDNS.
    pub fn query(id: u16, name: Name, qtype: u16) -> Message {
        Message { header: Header { id, ..Header::default() }, questions: vec![Question { name, qtype, qclass: CLASS_IN }], ..Message::default() }
    }

    /// The full rcode, including the EDNS extension.
    pub fn rcode(&self) -> u16 {
        (self.edns.map_or(0, |e| e.ext_rcode) as u16) << 4 | self.header.rcode as u16
    }

    /// Sets the full rcode.  An extended rcode (over 15) needs `edns`.
    pub fn set_rcode(&mut self, rcode: u16) {
        self.header.rcode = (rcode & 0xf) as u8;
        if let Some(e) = &mut self.edns {
            e.ext_rcode = (rcode >> 4) as u8;
        }
    }

    pub fn parse(bytes: &[u8]) -> Result<Message, String> {
        let mut r = Reader { b: bytes, pos: 0 };
        let id = r.u16()?;
        let header = Header::from_flags(id, r.u16()?);
        let counts = [r.u16()?, r.u16()?, r.u16()?, r.u16()?];
        let mut m = Message { header, ..Message::default() };
        for _ in 0..counts[0] {
            m.questions.push(Question { name: r.name()?, qtype: r.u16()?, qclass: r.u16()? });
        }
        for _ in 0..counts[1] {
            m.answers.push(r.record()?.rec()?);
        }
        for _ in 0..counts[2] {
            m.authority.push(r.record()?.rec()?);
        }
        for _ in 0..counts[3] {
            match r.record()? {
                Parsed::Rec(rec) => m.additional.push(rec),
                Parsed::Opt(_) if m.edns.is_some() => return Err("more than one OPT record".into()),
                Parsed::Opt(e) => m.edns = Some(e),
            }
        }
        // Trailing bytes are tolerated.
        Ok(m)
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer { b: Vec::with_capacity(512), names: Vec::new() };
        w.u16(self.header.id);
        w.u16(self.header.flags());
        w.u16(self.questions.len() as u16);
        w.u16(self.answers.len() as u16);
        w.u16(self.authority.len() as u16);
        w.u16((self.additional.len() + self.edns.is_some() as usize) as u16);
        for q in &self.questions {
            w.name(&q.name);
            w.u16(q.qtype);
            w.u16(q.qclass);
        }
        for rec in self.answers.iter().chain(&self.authority).chain(&self.additional) {
            w.record(rec);
        }
        if let Some(e) = &self.edns {
            w.u8(0); // root
            w.u16(TYPE_OPT);
            w.u16(e.udp_size);
            w.u32((e.ext_rcode as u32) << 24 | (e.version as u32) << 16 | (e.dnssec_ok as u32) << 15);
            w.u16(0);
        }
        w.b
    }
}

struct Reader<'a> {
    b: &'a [u8],
    pos: usize,
}

/// A record as read: an ordinary one, or the OPT pseudo-record.
enum Parsed {
    Rec(Record),
    Opt(Edns),
}

impl Parsed {
    fn rec(self) -> Result<Record, String> {
        match self {
            Parsed::Rec(r) => Ok(r),
            Parsed::Opt(_) => Err("an OPT record outside the additional section".into()),
        }
    }
}

impl Reader<'_> {
    fn take(&mut self, n: usize) -> Result<&[u8], String> {
        let s = self.b.get(self.pos..self.pos.checked_add(n).ok_or("overflow")?).ok_or("message truncated")?;
        self.pos += n;
        Ok(s)
    }
    fn u16(&mut self) -> Result<u16, String> {
        let s = self.take(2)?;
        Ok(u16::from_be_bytes([s[0], s[1]]))
    }
    fn u32(&mut self) -> Result<u32, String> {
        let s = self.take(4)?;
        Ok(u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
    }

    /// A possibly compressed name.  Compression pointers must point strictly
    /// backwards, which rules out loops.
    fn name(&mut self) -> Result<Name, String> {
        let mut labels = Vec::new();
        let mut total = 1;
        let mut pos = self.pos;
        let mut resume = None;
        loop {
            let len = *self.b.get(pos).ok_or("name truncated")? as usize;
            match len & 0xc0 {
                0x00 if len == 0 => {
                    pos += 1;
                    break;
                }
                0x00 => {
                    let label = self.b.get(pos + 1..pos + 1 + len).ok_or("name truncated")?;
                    total += len + 1;
                    if total > MAX_NAME {
                        return Err("name too long".into());
                    }
                    labels.push(label.to_vec());
                    pos += 1 + len;
                }
                0xc0 => {
                    let lo = *self.b.get(pos + 1).ok_or("name truncated")? as usize;
                    let target = (len & 0x3f) << 8 | lo;
                    if target >= pos {
                        return Err("compression pointer does not point backwards".into());
                    }
                    resume.get_or_insert(pos + 2);
                    pos = target;
                }
                _ => return Err("unsupported label type".into()),
            }
        }
        self.pos = resume.unwrap_or(pos);
        Ok(Name { labels })
    }

    fn record(&mut self) -> Result<Parsed, String> {
        let name = self.name()?;
        let rtype = self.u16()?;
        let class = self.u16()?;
        let ttl = self.u32()?;
        let len = self.u16()? as usize;
        let end = self.pos + len;
        if end > self.b.len() {
            return Err("record data truncated".into());
        }
        if rtype == TYPE_OPT {
            if !name.is_root() {
                return Err("an OPT record must belong to the root".into());
            }
            self.pos = end; // options are skipped
            return Ok(Parsed::Opt(Edns { udp_size: class, ext_rcode: (ttl >> 24) as u8, version: (ttl >> 16) as u8, dnssec_ok: ttl & 0x8000 != 0 }));
        }
        let data = match rtype {
            TYPE_A if len == 4 => {
                let s = self.take(4)?;
                RData::A(Ipv4Addr::new(s[0], s[1], s[2], s[3]))
            }
            TYPE_AAAA if len == 16 => {
                let s: [u8; 16] = self.take(16)?.try_into().expect("16 bytes");
                RData::Aaaa(Ipv6Addr::from(s))
            }
            TYPE_A | TYPE_AAAA => return Err("address of the wrong length".into()),
            TYPE_NS => RData::Ns(self.name()?),
            TYPE_CNAME => RData::Cname(self.name()?),
            TYPE_SOA => RData::Soa(Soa {
                mname: self.name()?,
                rname: self.name()?,
                serial: self.u32()?,
                refresh: self.u32()?,
                retry: self.u32()?,
                expire: self.u32()?,
                minimum: self.u32()?,
            }),
            TYPE_MX => RData::Mx { preference: self.u16()?, exchange: self.name()? },
            TYPE_SRV => RData::Srv { priority: self.u16()?, weight: self.u16()?, port: self.u16()?, target: self.name()? },
            TYPE_TXT => {
                let mut strings = Vec::new();
                while self.pos < end {
                    let k = self.take(1)?[0] as usize;
                    strings.push(self.take(k)?.to_vec());
                }
                RData::Txt(strings)
            }
            _ => RData::Other { rtype, bytes: self.take(len)?.to_vec() },
        };
        if self.pos != end {
            return Err("record data length does not match its contents".into());
        }
        Ok(Parsed::Rec(Record { name, class, ttl, data }))
    }
}

struct Writer {
    b: Vec<u8>,
    /// Names already written (lower-cased label lists) and where, for compression.
    names: Vec<(Vec<Vec<u8>>, u16)>,
}

impl Writer {
    fn u8(&mut self, v: u8) {
        self.b.push(v);
    }
    fn u16(&mut self, v: u16) {
        self.b.extend_from_slice(&v.to_be_bytes());
    }
    fn u32(&mut self, v: u32) {
        self.b.extend_from_slice(&v.to_be_bytes());
    }

    /// Writes a name, pointing at an earlier copy of its longest known suffix.
    fn name(&mut self, n: &Name) {
        for i in 0..n.labels.len() {
            let suffix: Vec<Vec<u8>> = n.labels[i..].iter().map(|l| l.to_ascii_lowercase()).collect();
            if let Some(&(_, at)) = self.names.iter().find(|(s, _)| *s == suffix) {
                self.u16(0xc000 | at);
                return;
            }
            if self.b.len() < 0x4000 {
                self.names.push((suffix, self.b.len() as u16));
            }
            self.u8(n.labels[i].len() as u8);
            self.b.extend_from_slice(&n.labels[i]);
        }
        self.u8(0);
    }

    /// Writes a name in full, for records whose names mustn't be compressed.
    fn whole_name(&mut self, n: &Name) {
        for label in &n.labels {
            self.u8(label.len() as u8);
            self.b.extend_from_slice(label);
        }
        self.u8(0);
    }

    fn record(&mut self, r: &Record) {
        self.name(&r.name);
        self.u16(r.data.rtype());
        self.u16(r.class);
        self.u32(r.ttl);
        let at = self.b.len();
        self.u16(0);
        match &r.data {
            RData::A(ip) => self.b.extend_from_slice(&ip.octets()),
            RData::Aaaa(ip) => self.b.extend_from_slice(&ip.octets()),
            RData::Ns(n) | RData::Cname(n) => self.name(n),
            RData::Soa(s) => {
                self.name(&s.mname);
                self.name(&s.rname);
                for v in [s.serial, s.refresh, s.retry, s.expire, s.minimum] {
                    self.u32(v);
                }
            }
            RData::Txt(strings) => {
                for t in strings {
                    let t = &t[..t.len().min(255)];
                    self.b.push(t.len() as u8);
                    self.b.extend_from_slice(t);
                }
            }
            RData::Mx { preference, exchange } => {
                self.u16(*preference);
                self.name(exchange);
            }
            RData::Srv { priority, weight, port, target } => {
                for v in [priority, weight, port] {
                    self.u16(*v);
                }
                self.whole_name(target); // RFC 2782
            }
            RData::Other { bytes, .. } => self.b.extend_from_slice(bytes),
        }
        let len = (self.b.len() - at - 2) as u16;
        self.b[at..at + 2].copy_from_slice(&len.to_be_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(s: &str) -> Name {
        Name::parse(s).unwrap()
    }

    fn full_message() -> Message {
        let apex = name("cluster.example.com");
        Message {
            header: Header { id: 0xbeef, qr: true, aa: true, rd: true, rcode: 3, ..Header::default() },
            questions: vec![Question { name: name("www.cluster.example.com"), qtype: TYPE_A, qclass: CLASS_IN }],
            answers: vec![
                Record::new(name("www.cluster.example.com"), 5, RData::A(Ipv4Addr::new(192, 0, 2, 1))),
                Record::new(name("node1.cluster.example.com"), 300, RData::Aaaa("2001:db8::1".parse().unwrap())),
                Record::new(name("leader.cluster.example.com"), 5, RData::Cname(name("node1.cluster.example.com"))),
                Record::new(apex.clone(), 300, RData::Ns(name("node0.cluster.example.com"))),
            ],
            authority: vec![Record::new(
                apex,
                5,
                RData::Soa(Soa {
                    mname: name("node0.cluster.example.com"),
                    rname: name("hostmaster.cluster.example.com"),
                    serial: 1,
                    refresh: 2,
                    retry: 3,
                    expire: 4,
                    minimum: 5,
                }),
            )],
            additional: vec![
                Record::new(name("example.org"), 7, RData::Mx { preference: 10, exchange: name("mx.example.org") }),
                Record::new(name("_imaps._tcp.example.org"), 7, RData::Srv { priority: 0, weight: 1, port: 993, target: name("mail.example.org") }),
                Record::new(name("x.example.org"), 7, RData::Txt(vec![b"hello".to_vec(), Vec::new(), vec![b'x'; 255]])),
                Record::new(name("x.example.org"), 7, RData::Other { rtype: 99, bytes: b"\x05hello".to_vec() }),
            ],
            edns: Some(Edns { udp_size: 1232, ext_rcode: 1, version: 0, dnssec_ok: true }),
        }
    }

    #[test]
    fn round_trips_and_compresses() {
        let m = full_message();
        let bytes = m.encode();
        let back = Message::parse(&bytes).unwrap();
        assert_eq!(back, m);
        assert_eq!(back.rcode(), 16 + 3);
        // Compression ignores case: a name points at an earlier one that differs only in case.
        let mut mixed = Message::query(1, name("WWW.Cluster.Example.COM"), TYPE_A);
        mixed.answers.push(Record::new(name("cluster.example.com"), 5, RData::A(Ipv4Addr::LOCALHOST)));
        let back = Message::parse(&mixed.encode()).unwrap();
        assert!(back.answers[0].name.eq_ignore_case(&name("cluster.example.com")));
        assert_eq!(mixed.encode().len(), 12 + 25 + 4 + 2 + 14, "the answer's name is a two-byte pointer");
        let copies = bytes.windows(7).filter(|w| w.eq_ignore_ascii_case(b"cluster")).count();
        assert_eq!(copies, 1, "the zone's name is written once and pointed to thereafter");
        // Every truncation is an error, never a panic.
        for k in 0..bytes.len() {
            assert!(Message::parse(&bytes[..k]).is_err(), "truncated at {k}");
        }
    }

    #[test]
    fn rejects_bad_names() {
        // A pointer to itself, and one pointing forwards.
        let mut q = Message::query(1, name("a.b"), TYPE_A).encode();
        q.truncate(12);
        q.extend_from_slice(&[0xc0, 12, 0, 1, 0, 1]);
        q[5] = 1;
        assert!(Message::parse(&q).is_err());
        q[13] = 14;
        assert!(Message::parse(&q).is_err());
        assert!(Name::parse(&"a".repeat(64)).is_err());
        assert!(Name::parse(&vec!["abcdefgh"; 32].join(".")).is_err());
        assert!(Name::parse("a..b").is_err());
        assert!(Name::parse("").unwrap().is_root());
    }

    #[test]
    fn names_compare_ignoring_case() {
        let n = name("WWW.Cluster.example.COM.");
        assert_eq!(n.strip_suffix(&name("cluster.example.com")).unwrap(), &[b"WWW".to_vec()]);
        assert_eq!(n.strip_suffix(&name("www.cluster.example.com")).unwrap(), &[] as &[Vec<u8>]);
        assert!(n.strip_suffix(&name("other.example.com")).is_none());
        assert!(n.eq_ignore_case(&name("www.cluster.example.com")));
        assert_eq!(name("a\\x.b").to_string(), "a\\\\x.b");
        assert_eq!(Name::root().to_string(), ".");
    }

    #[test]
    fn garbage_never_panics() {
        let mut x = 0x2545_f491u32;
        for len in 0..400 {
            let bytes: Vec<u8> = (0..len)
                .map(|_| {
                    x ^= x << 13;
                    x ^= x >> 17;
                    x ^= x << 5;
                    x as u8
                })
                .collect();
            let _ = Message::parse(&bytes);
            let mut framed = Message::query(7, name("a"), TYPE_A).encode()[..12].to_vec();
            framed.extend(&bytes);
            let _ = Message::parse(&framed);
        }
    }
}
