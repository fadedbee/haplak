//! Peer messages as JSON, the `"msg"` of a signed frame's payload (see
//! [`super::frame`]), and as postcard, the payload of an encrypted frame
//! (see [`encode_binary`]).
//!
//! Each message is an object with one key, the message's name, as in
//! `{"Status":{"len":12}}`.  The representation is chosen for reading, not
//! size:
//!
//! * a priority is `"H"` for the leader's reserved priority (`u64::MAX`),
//!   and otherwise 16 lower-case hex digits, because tools such as `jq`
//!   and JavaScript round 64-bit numbers;
//! * a read-index nonce, and a TXT generation, is `"INC.N"`: the sending
//!   node's incarnation and a number counting up within it;
//! * in a `Recorded` reply, a value's `cmds` is absent when it equals the
//!   commands of the request being answered (the proposer fills them in),
//!   and `first` or `agg` is absent when the register has none (`nil`).
//!
//! Anything else is as the types serialise elsewhere (commands and entries
//! as in the log's segments).  Unknown fields are rejected.  These wire types
//! mirror [`Msg`] and [`Reply`], so that the formats on disk (where a
//! priority is a number) stay as they are.

use super::bulk::{Bulk, JBulk, PBulk};
use super::msg::{Msg, Reply};
use super::blob::{Commitment, Item};
use super::txt::TxtRecord;
use super::types::{CmdId, Command, Entry, NodeId, Proposal, Slot, Step, LEADER_PRIORITY};
use serde::{Deserialize, Serialize};

/// A priority on the wire: `"H"` or 16 hex digits.
mod prio {
    use super::LEADER_PRIORITY;
    use serde::de::Error;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn text(p: u64) -> String {
        if p == LEADER_PRIORITY { "H".into() } else { format!("{p:016x}") }
    }

    pub fn parse(s: &str) -> Option<u64> {
        match s {
            "H" => Some(LEADER_PRIORITY),
            _ if s.len() == 16 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) => {
                // `H` has only one spelling.
                u64::from_str_radix(s, 16).ok().filter(|&p| p != LEADER_PRIORITY)
            }
            _ => None,
        }
    }

    pub fn serialize<S: Serializer>(p: &u64, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&text(*p))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<u64, D::Error> {
        let s = String::deserialize(d)?;
        parse(&s).ok_or_else(|| D::Error::custom(format!("bad priority {s:?}: expected \"H\" or 16 hex digits")))
    }
}

/// A proposer's id on the wire: 16 hex digits (as `jq` and JavaScript
/// round 64-bit numbers).
mod pid {
    use serde::de::Error;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(p: &u64, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&format!("{p:016x}"))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<u64, D::Error> {
        let s = String::deserialize(d)?;
        let ok = s.len() == 16 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
        ok.then(|| u64::from_str_radix(&s, 16).ok()).flatten().ok_or_else(|| D::Error::custom(format!("bad proposer id {s:?}: expected 16 hex digits")))
    }
}

/// A read-index nonce on the wire: `"INC.N"`.
mod nonce {
    use serde::de::Error;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(n: &u64, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&format!("{}.{}", n >> 32, n & 0xffff_ffff))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<u64, D::Error> {
        let s = String::deserialize(d)?;
        let bad = || D::Error::custom(format!("bad nonce {s:?}: expected \"INC.N\""));
        let (inc, n) = s.split_once('.').ok_or_else(bad)?;
        let (inc, n): (u32, u32) = (inc.parse().map_err(|_| bad())?, n.parse().map_err(|_| bad())?);
        Ok((inc as u64) << 32 | n as u64)
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WProposal {
    #[serde(with = "prio")]
    priority: u64,
    proposer: NodeId,
    cmds: Vec<Command>,
    stamp: u64,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WReply {
    #[serde(with = "prio")]
    priority: u64,
    proposer: NodeId,
    /// Absent: the commands of the request being answered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cmds: Option<Vec<Command>>,
    stamp: u64,
}

/// [`Msg`] as it appears on the wire.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
enum WMsg {
    Record {
        slot: Slot,
        step: Step,
        p: WProposal,
        #[serde(with = "pid")]
        pid: u64,
    },
    Recorded {
        slot: Slot,
        req: Step,
        step: Step,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        first: Option<WReply>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agg: Option<WReply>,
        #[serde(with = "pid")]
        pid: u64,
    },
    Decided {
        slot: Slot,
        entry: Entry,
    },
    Forward {
        cmds: Vec<Command>,
    },
    Status {
        len: u64,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        hello: bool,
    },
    Fetch {
        start: Slot,
        max: u64,
    },
    Entries {
        start: Slot,
        entries: Vec<Entry>,
    },
    ReadIndex {
        #[serde(with = "nonce")]
        nonce: u64,
    },
    ReadIndexReply {
        #[serde(with = "nonce")]
        nonce: u64,
        high: Slot,
    },
    Txt {
        #[serde(rename = "gen", with = "nonce")]
        generation: u64,
        records: Vec<TxtRecord>,
    },
    TxtAck {
        #[serde(rename = "gen", with = "nonce")]
        generation: u64,
    },
    Bulk(JBulk),
    Compacted {
        base: Slot,
        len: Slot,
    },
}

impl From<&Reply> for WReply {
    fn from(r: &Reply) -> WReply {
        WReply { priority: r.priority, proposer: r.proposer, cmds: r.cmds.clone(), stamp: r.stamp }
    }
}

impl From<WReply> for Reply {
    fn from(r: WReply) -> Reply {
        Reply { priority: r.priority, proposer: r.proposer, cmds: r.cmds, stamp: r.stamp }
    }
}

impl From<&Msg> for WMsg {
    fn from(m: &Msg) -> WMsg {
        match m.clone() {
            Msg::Record { slot, step, p, pid } => WMsg::Record { slot, step, p: WProposal { priority: p.priority, proposer: p.proposer, cmds: p.cmds, stamp: p.stamp }, pid },
            Msg::Recorded { slot, req, step, first, agg, pid } => {
                WMsg::Recorded { slot, req, step, first: first.as_ref().map(WReply::from), agg: agg.as_ref().map(WReply::from), pid }
            }
            Msg::Decided { slot, entry } => WMsg::Decided { slot, entry },
            Msg::Forward { cmds } => WMsg::Forward { cmds },
            Msg::Status { len, hello } => WMsg::Status { len, hello },
            Msg::Fetch { start, max } => WMsg::Fetch { start, max },
            Msg::Entries { start, entries } => WMsg::Entries { start, entries },
            Msg::ReadIndex { nonce } => WMsg::ReadIndex { nonce },
            Msg::ReadIndexReply { nonce, high } => WMsg::ReadIndexReply { nonce, high },
            Msg::Txt { generation, records } => WMsg::Txt { generation, records },
            Msg::TxtAck { generation } => WMsg::TxtAck { generation },
            Msg::Bulk(b) => WMsg::Bulk(JBulk::from(&b)),
            Msg::Compacted { base, len } => WMsg::Compacted { base, len },
        }
    }
}

impl TryFrom<WMsg> for Msg {
    type Error = &'static str;

    fn try_from(m: WMsg) -> Result<Msg, &'static str> {
        Ok(match m {
            WMsg::Record { slot, step, p, pid } => Msg::Record { slot, step, p: Proposal { priority: p.priority, proposer: p.proposer, cmds: p.cmds, stamp: p.stamp }, pid },
            WMsg::Recorded { slot, req, step, first, agg, pid } => Msg::Recorded { slot, req, step, first: first.map(Reply::from), agg: agg.map(Reply::from), pid },
            WMsg::Decided { slot, entry } => Msg::Decided { slot, entry },
            WMsg::Forward { cmds } => Msg::Forward { cmds },
            WMsg::Status { len, hello } => Msg::Status { len, hello },
            WMsg::Fetch { start, max } => Msg::Fetch { start, max },
            WMsg::Entries { start, entries } => Msg::Entries { start, entries },
            WMsg::ReadIndex { nonce } => Msg::ReadIndex { nonce },
            WMsg::ReadIndexReply { nonce, high } => Msg::ReadIndexReply { nonce, high },
            WMsg::Txt { generation, records } => Msg::Txt { generation, records },
            WMsg::TxtAck { generation } => Msg::TxtAck { generation },
            WMsg::Bulk(b) => Msg::Bulk(b.into_bulk().ok_or("bad bulk message")?),
            WMsg::Compacted { base, len } => Msg::Compacted { base, len },
        })
    }
}

impl Serialize for Msg {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        WMsg::from(self).serialize(s)
    }
}

impl<'de> Deserialize<'de> for Msg {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Msg, D::Error> {
        Msg::try_from(WMsg::deserialize(d)?).map_err(serde::de::Error::custom)
    }
}

// Encrypted frames carry messages as postcard (a compact binary form, with
// integers as varints).  postcard has no field names, so these mirror types
// have no omitted fields and no custom forms: every field is always there,
// in declaration order, and an enum variant is its index.  So any change to
// them, even a reordering, changes the bytes, and must bump
// `frame::VERSION`; the `pinned` test below catches accidental ones.

#[derive(Serialize, Deserialize)]
struct PCommand {
    id: CmdId,
    key: Option<String>,
    text: String,
    items: Vec<PItem>,
}

#[derive(Serialize, Deserialize)]
struct PItem {
    c: [u8; 32],
}

#[derive(Serialize, Deserialize)]
struct PProposal {
    priority: u64,
    proposer: NodeId,
    cmds: Vec<PCommand>,
    stamp: u64,
}

#[derive(Serialize, Deserialize)]
struct PReply {
    priority: u64,
    proposer: NodeId,
    cmds: Option<Vec<PCommand>>,
    stamp: u64,
}

#[derive(Serialize, Deserialize)]
struct PEntry {
    by: NodeId,
    at: u64,
    cmds: Vec<PCommand>,
}

#[derive(Serialize, Deserialize)]
struct PTxtRecord {
    name: String,
    value: String,
    ttl_ms: u64,
}

/// [`Msg`] as encrypted frames carry it.  Variants may only ever be added at
/// the end, with a new `frame::VERSION`.
#[derive(Serialize, Deserialize)]
enum PMsg {
    Record { slot: Slot, step: Step, p: PProposal, pid: u64 },
    Recorded { slot: Slot, req: Step, step: Step, first: Option<PReply>, agg: Option<PReply>, pid: u64 },
    Decided { slot: Slot, entry: PEntry },
    Forward { cmds: Vec<PCommand> },
    Status { len: u64, hello: bool },
    Fetch { start: Slot, max: u64 },
    Entries { start: Slot, entries: Vec<PEntry> },
    ReadIndex { nonce: u64 },
    ReadIndexReply { nonce: u64, high: Slot },
    Txt { generation: u64, records: Vec<PTxtRecord> },
    TxtAck { generation: u64 },
    Bulk(PBulk),
    Compacted { base: Slot, len: Slot },
}

fn p_items(items: &[Item]) -> Vec<PItem> {
    items.iter().map(|i| PItem { c: i.c.0 }).collect()
}

fn items_of(items: Vec<PItem>) -> Vec<Item> {
    items
        .into_iter()
        .map(|i| Item::new(Commitment(i.c)))
        .collect()
}

fn p_cmds(cmds: &[Command]) -> Vec<PCommand> {
    cmds.iter().map(|c| PCommand { id: c.id, key: c.key.clone(), text: c.text.clone(), items: p_items(&c.items) }).collect()
}

fn cmds_of(cmds: Vec<PCommand>) -> Vec<Command> {
    cmds.into_iter().map(|c| Command { id: c.id, key: c.key, text: c.text, items: items_of(c.items) }).collect()
}

fn p_reply(r: &Reply) -> PReply {
    PReply { priority: r.priority, proposer: r.proposer, cmds: r.cmds.as_deref().map(p_cmds), stamp: r.stamp }
}

fn reply_of(r: PReply) -> Reply {
    Reply { priority: r.priority, proposer: r.proposer, cmds: r.cmds.map(cmds_of), stamp: r.stamp }
}

fn p_entry(e: &Entry) -> PEntry {
    PEntry { by: e.by, at: e.at, cmds: p_cmds(&e.cmds) }
}

fn entry_of(e: PEntry) -> Entry {
    Entry { by: e.by, at: e.at, cmds: cmds_of(e.cmds) }
}

impl From<&Msg> for PMsg {
    fn from(m: &Msg) -> PMsg {
        match m {
            Msg::Record { slot, step, p, pid } => {
                PMsg::Record { slot: *slot, step: *step, p: PProposal { priority: p.priority, proposer: p.proposer, cmds: p_cmds(&p.cmds), stamp: p.stamp }, pid: *pid }
            }
            Msg::Recorded { slot, req, step, first, agg, pid } => {
                PMsg::Recorded { slot: *slot, req: *req, step: *step, first: first.as_ref().map(p_reply), agg: agg.as_ref().map(p_reply), pid: *pid }
            }
            Msg::Decided { slot, entry } => PMsg::Decided { slot: *slot, entry: p_entry(entry) },
            Msg::Forward { cmds } => PMsg::Forward { cmds: p_cmds(cmds) },
            Msg::Status { len, hello } => PMsg::Status { len: *len, hello: *hello },
            Msg::Fetch { start, max } => PMsg::Fetch { start: *start, max: *max },
            Msg::Entries { start, entries } => PMsg::Entries { start: *start, entries: entries.iter().map(p_entry).collect() },
            Msg::ReadIndex { nonce } => PMsg::ReadIndex { nonce: *nonce },
            Msg::ReadIndexReply { nonce, high } => PMsg::ReadIndexReply { nonce: *nonce, high: *high },
            Msg::Txt { generation, records } => PMsg::Txt {
                generation: *generation,
                records: records.iter().map(|r| PTxtRecord { name: r.name.clone(), value: r.value.clone(), ttl_ms: r.ttl_ms }).collect(),
            },
            Msg::TxtAck { generation } => PMsg::TxtAck { generation: *generation },
            Msg::Bulk(b) => PMsg::Bulk(PBulk::from(b)),
            Msg::Compacted { base, len } => PMsg::Compacted { base: *base, len: *len },
        }
    }
}

impl From<PMsg> for Msg {
    fn from(m: PMsg) -> Msg {
        match m {
            PMsg::Record { slot, step, p, pid } => Msg::Record { slot, step, p: Proposal { priority: p.priority, proposer: p.proposer, cmds: cmds_of(p.cmds), stamp: p.stamp }, pid },
            PMsg::Recorded { slot, req, step, first, agg, pid } => Msg::Recorded { slot, req, step, first: first.map(reply_of), agg: agg.map(reply_of), pid },
            PMsg::Decided { slot, entry } => Msg::Decided { slot, entry: entry_of(entry) },
            PMsg::Forward { cmds } => Msg::Forward { cmds: cmds_of(cmds) },
            PMsg::Status { len, hello } => Msg::Status { len, hello },
            PMsg::Fetch { start, max } => Msg::Fetch { start, max },
            PMsg::Entries { start, entries } => Msg::Entries { start, entries: entries.into_iter().map(entry_of).collect() },
            PMsg::ReadIndex { nonce } => Msg::ReadIndex { nonce },
            PMsg::ReadIndexReply { nonce, high } => Msg::ReadIndexReply { nonce, high },
            PMsg::Txt { generation, records } => {
                Msg::Txt { generation, records: records.into_iter().map(|r| TxtRecord { name: r.name, value: r.value, ttl_ms: r.ttl_ms }).collect() }
            }
            PMsg::TxtAck { generation } => Msg::TxtAck { generation },
            PMsg::Bulk(b) => Msg::Bulk(Bulk::from(b)),
            PMsg::Compacted { base, len } => Msg::Compacted { base, len },
        }
    }
}

/// A message as postcard, the payload of an encrypted frame.
pub fn encode_binary(msg: &Msg) -> Vec<u8> {
    postcard::to_allocvec(&PMsg::from(msg)).expect("messages always serialise")
}

/// A message from its postcard bytes, all of which it must use; `None` if
/// they are not one.
pub fn decode_binary(bytes: &[u8]) -> Option<Msg> {
    match postcard::take_from_bytes::<PMsg>(bytes) {
        Ok((m, [])) => Some(Msg::from(m)),
        _ => None,
    }
}

/// The JSON text of a message.
pub fn encode(msg: &Msg) -> String {
    serde_json::to_string(msg).expect("messages always serialise")
}

/// A message from its JSON text; `None` if it is not one.
pub fn decode(text: &str) -> Option<Msg> {
    serde_json::from_str(text).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::types::CmdId;

    fn cmd(seq: u64, key: Option<&str>) -> Command {
        Command { id: CmdId { node: 3, inc: 2, seq }, key: key.map(String::from), text: format!("text {seq} ✓ \"quoted\"."), items: Vec::new() }
    }

    pub(crate) fn every_message() -> Vec<Msg> {
        let mut with_items = cmd(1, Some("k"));
        with_items.items = vec![Item::new(Commitment([5; 32])), Item::new(Commitment([6; 32]))];
        let p = Proposal { stamp: 0, priority: LEADER_PRIORITY, proposer: 4, cmds: vec![cmd(0, None), with_items] };
        let e = Entry { at: 0, by: 1, cmds: vec![cmd(7, None)] };
        let m = crate::core::blob::Manifest::of([1; 16], b"file");
        vec![
            Msg::Record { pid: 0, slot: 1 << 40, step: 4, p: p.clone() },
            Msg::Record { pid: 0, slot: 2, step: 8, p: Proposal { priority: 0x3f2a_9c00_0000_0001, ..p.clone() } },
            Msg::Recorded { pid: 0,
                slot: 9,
                req: 4,
                step: 5,
                first: Some(Reply { stamp: 0, priority: 7, proposer: 2, cmds: None }),
                agg: Some(Reply { stamp: 0, priority: 8, proposer: 0, cmds: Some(p.cmds.clone()) }),
            },
            Msg::Recorded { pid: 0, slot: 0, req: 0, step: 0, first: None, agg: None },
            Msg::Decided { slot: 3, entry: e.clone() },
            Msg::Forward { cmds: vec![] },
            Msg::Forward { cmds: p.cmds.clone() },
            Msg::Status { len: 1 << 50, hello: false },
            Msg::Status { len: 0, hello: true },
            Msg::Fetch { start: 5, max: 64 },
            Msg::Compacted { base: 1 << 40, len: (1 << 40) + 9 },
            Msg::Entries { start: 2, entries: vec![e.clone(), Entry { at: 0, by: 0, cmds: vec![] }] },
            Msg::Bulk(Bulk::Begin { id: 7 << 32 | 1 }),
            Msg::Bulk(Bulk::Piece { id: 2, index: 3, data: b"\x00\xffpiece".to_vec() }),
            Msg::Bulk(Bulk::Finish { id: 2, manifest: m.bytes() }),
            Msg::Bulk(Bulk::Held { id: 2, c: m.commitment() }),
            Msg::Bulk(Bulk::Want { id: 2, pieces: vec![0, 4], restart: true }),
            Msg::Bulk(Bulk::Refused { id: 2, reason: "short of disk".into() }),
            Msg::Bulk(Bulk::Abort { id: 2 }),
            Msg::Bulk(Bulk::Wanted { c: m.commitment(), from: 1 }),
            Msg::Bulk(Bulk::ItemPiece { c: m.commitment(), manifest: m.bytes(), index: 0, data: b"file".to_vec() }),
            Msg::Bulk(Bulk::NoItem { c: m.commitment() }),
            Msg::Bulk(Bulk::SnapshotWanted { from: 1 << 33 }),
            Msg::Bulk(Bulk::SnapshotOffer { id: 3, slot: 900, len: 1 << 40, piece_bytes: 64 << 20, base: br#"{"slot":900}"#.to_vec() }),
            Msg::Bulk(Bulk::SnapshotHashes { id: 3, first: 4096, hashes: vec![[7; 32], [8; 32]] }),
            Msg::Bulk(Bulk::SnapshotGet { id: 3, offset: 64 << 20, count: 16 }),
            Msg::Bulk(Bulk::SnapshotChunk { id: 3, offset: 1 << 20, data: b"\x00dump".to_vec() }),
            Msg::Bulk(Bulk::NoSnapshot { reason: "writing one".into(), wait: true }),
            Msg::ReadIndex { nonce: (7 << 32) | 3 },
            Msg::ReadIndexReply { nonce: u64::MAX, high: 1 << 40 },
            Msg::Txt { generation: (3 << 32) | 1, records: vec![TxtRecord { name: "_acme-challenge.www.cluster.example.com".into(), value: "abc".into(), ttl_ms: 600_000 }] },
            Msg::Txt { generation: 3 << 32, records: vec![] },
            Msg::TxtAck { generation: (3 << 32) | 1 },
        ]
    }

    #[test]
    fn round_trips() {
        for msg in every_message() {
            let text = encode(&msg);
            let back = decode(&text);
            assert_eq!(back, Some(msg.clone()), "{text}");
        }
    }

    #[test]
    fn round_trips_as_postcard() {
        for msg in every_message() {
            let bytes = encode_binary(&msg);
            assert_eq!(decode_binary(&bytes), Some(msg.clone()), "{msg:?}");
            assert_eq!(decode_binary(&[&bytes[..], &[0]].concat()), None, "trailing bytes");
            for len in 0..bytes.len() {
                assert_eq!(decode_binary(&bytes[..len]), None, "{msg:?} cut to {len} bytes");
            }
        }
        assert_eq!(decode_binary(&[13]), None, "an unknown variant");
        assert_eq!(decode_binary(&[4, 0, 2]), None, "a bool that is not 0 or 1");
    }

    /// The postcard bytes of every message, pinned: a failure here means the
    /// encrypted wire format changed, which needs a new `frame::VERSION`.
    #[test]
    fn pinned() {
        let hex: Vec<String> = every_message().iter().map(|m| encode_binary(m).iter().map(|b| format!("{b:02x}")).collect()).collect();
        assert_eq!(hex, PINNED.to_vec(), "{hex:#?}");
    }

    const PINNED: [&str; 33] = [
        "0080808080802004ffffffffffffffffff010402030200001474657874203020e29c93202271756f746564222e0003020101016b1474657874203120e29c93202271756f746564222e02050505050505050505050505050505050505050505050505050505050505050506060606060606060606060606060606060606060606060606060606060606060000",
        "000208818080808080a7953f0402030200001474657874203020e29c93202271756f746564222e0003020101016b1474657874203120e29c93202271756f746564222e02050505050505050505050505050505050505050505050505050505050505050506060606060606060606060606060606060606060606060606060606060606060000",
        "0109040501070200000108000102030200001474657874203020e29c93202271756f746564222e0003020101016b1474657874203120e29c93202271756f746564222e02050505050505050505050505050505050505050505050505050505050505050506060606060606060606060606060606060606060606060606060606060606060000",
        "01000000000000",
        "0203010001030207001474657874203720e29c93202271756f746564222e00",
        "0300",
        "0302030200001474657874203020e29c93202271756f746564222e0003020101016b1474657874203120e29c93202271756f746564222e0205050505050505050505050505050505050505050505050505050505050505050606060606060606060606060606060606060606060606060606060606060606",
        "04808080808080800200",
        "040001",
        "050540",
        "0c808080808020898080808020",
        "060202010001030207001474657874203720e29c93202271756f746564222e00000000",
        "0b008180808070",
        "0b0102030700ff7069656365",
        "0b0202407170782d6974656d0101010101010101010101010101010100000000000000043b9c358f36f0a31b6ad3e14f309c7cf198ac9246e8316f9ce543d5b19ac02b80",
        "0b030232de969832dad2125c39a36a4fe09924e1b739ff49f4c7083f6b331386299c24",
        "0b040202000401",
        "0b05020d73686f7274206f66206469736b",
        "0b0602",
        "0b0732de969832dad2125c39a36a4fe09924e1b739ff49f4c7083f6b331386299c2401",
        "0b0832de969832dad2125c39a36a4fe09924e1b739ff49f4c7083f6b331386299c24407170782d6974656d0101010101010101010101010101010100000000000000043b9c358f36f0a31b6ad3e14f309c7cf198ac9246e8316f9ce543d5b19ac02b80000466696c65",
        "0b0932de969832dad2125c39a36a4fe09924e1b739ff49f4c7083f6b331386299c24",
        "0b0a8080808020",
        "0b0b038407808080808020808080200c7b22736c6f74223a3930307d",
        "0b0c0380200207070707070707070707070707070707070707070707070707070707070707070808080808080808080808080808080808080808080808080808080808080808",
        "0b0d038080802010",
        "0b0e03808040050064756d70",
        "0b0f0b77726974696e67206f6e6501",
        "078380808070",
        "08ffffffffffffffffff01808080808020",
        "09818080803001275f61636d652d6368616c6c656e67652e7777772e636c75737465722e6578616d706c652e636f6d03616263c0cf24",
        "09808080803000",
        "0a8180808030",
    ];

    #[test]
    fn reads_as_documented() {
        let cmds = vec![Command { id: CmdId { node: 0, inc: 1, seq: 5 }, key: None, text: "x".into(), items: Vec::new() }];
        let p = Proposal { priority: LEADER_PRIORITY, proposer: 0, cmds, stamp: 1_764_000_000_000 };
        assert_eq!(
            encode(&Msg::Record { slot: 5, step: 4, p, pid: 0x1f2e_3d4c_5b6a_7988 }),
            r#"{"Record":{"slot":5,"step":4,"p":{"priority":"H","proposer":0,"cmds":[{"id":{"node":0,"inc":1,"seq":5},"text":"x"}],"stamp":1764000000000},"pid":"1f2e3d4c5b6a7988"}}"#
        );
        let r = Msg::Recorded { slot: 5, req: 8, step: 8, first: Some(Reply { priority: 0xab, proposer: 2, cmds: None, stamp: 1_764_000_000_000 }), agg: None, pid: 0x1f2e_3d4c_5b6a_7988 };
        assert_eq!(encode(&r), r#"{"Recorded":{"slot":5,"req":8,"step":8,"first":{"priority":"00000000000000ab","proposer":2,"stamp":1764000000000},"pid":"1f2e3d4c5b6a7988"}}"#);
        assert_eq!(encode(&Msg::ReadIndex { nonce: (4 << 32) | 17 }), r#"{"ReadIndex":{"nonce":"4.17"}}"#);
        assert_eq!(encode(&Msg::Status { len: 12, hello: false }), r#"{"Status":{"len":12}}"#, "hello only when set");
        assert_eq!(encode(&Msg::Status { len: 0, hello: true }), r#"{"Status":{"len":0,"hello":true}}"#);
        let txt = Msg::Txt { generation: (2 << 32) | 5, records: vec![TxtRecord { name: "_acme-challenge.x".into(), value: "v".into(), ttl_ms: 9 }] };
        assert_eq!(encode(&txt), r#"{"Txt":{"gen":"2.5","records":[{"name":"_acme-challenge.x","value":"v","ttl_ms":9}]}}"#);
        assert_eq!(encode(&Msg::TxtAck { generation: (2 << 32) | 5 }), r#"{"TxtAck":{"gen":"2.5"}}"#);
    }

    #[test]
    fn rejects_what_is_not_a_message() {
        for bad in [
            r#"{"Status":{"len":1,"extra":2}}"#,
            r#"{"Statuss":{"len":1}}"#,
            r#"{"Status":{}}"#,
            r#"{"Record":{"slot":1,"step":4,"p":{"priority":"ffffffffffffffff","proposer":0,"cmds":[]}}}"#,
            r#"{"Record":{"slot":1,"step":4,"p":{"priority":"FF00000000000000","proposer":0,"cmds":[]}}}"#,
            r#"{"Record":{"slot":1,"step":4,"p":{"priority":"ff","proposer":0,"cmds":[]}}}"#,
            r#"{"Record":{"slot":1,"step":4,"p":{"priority":18446744073709551615,"proposer":0,"cmds":[]}}}"#,
            r#"{"ReadIndex":{"nonce":"4"}}"#,
            r#"{"ReadIndex":{"nonce":"4.99999999999"}}"#,
            r#"{"Txt":{"gen":"1.1","records":[{"name":"x","value":"v"}]}}"#,
            r#"{"Submit":{"text":"x"}}"#,
            "",
            "{",
            "null",
        ] {
            assert_eq!(decode(bad), None, "{bad}");
        }
    }
}
