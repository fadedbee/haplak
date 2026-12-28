//! What a node keeps on disk, and the rules for keeping it, without the
//! files themselves: the line formats of the log's segments
//! (`log/<slot>.jsonl`) and `recorder.wal`,
//! reading them back, and [`Wal`], which decides when the recorder WAL is
//! appended to, rewritten or allowed to forget.  [`crate::storage`] carries
//! these out on real files; the simulator carries them out on byte buffers,
//! so both follow the same policy.
//!
//! The rules that matter for safety:
//!
//! * a register or lead mark is forgotten only once its slot's log line is
//!   durable ([`Wal::appended`] then [`Wal::log_durable`]), because until
//!   then a restart finds the slot undecided again;
//! * only a torn final line (one without its newline) is ever discarded on
//!   reading; any other line that cannot be read is an error, never a
//!   reason to cut the file short.

use super::base::Base;
use super::isr::Isr;
use super::log::Log;
use super::types::{Command, Entry, NodeId, Slot};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// One line of a log segment: one decided slot.
#[derive(Serialize, Deserialize)]
struct LogLine<C> {
    slot: Slot,
    by: NodeId,
    /// The slot's stamp, in ms (0 in lines written before stamps existed).
    #[serde(default)]
    at: u64,
    cmds: C,
    /// Which commands repeated earlier ones and were not applied (absent: none).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    dup: Vec<bool>,
}

/// One line of `recorder.wal`: which one, its keys say.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum WalLine {
    Isr { slot: Slot, isr: Isr },
    Led { led: Slot },
    /// A floor promise, `[floor, from]` (see [`super::floor`]; prototype).
    Promise { promise: (u64, Slot) },
}

// Not derived (`untagged`): that reads a line into serde's own buffer first, in which a
// command written as JSON (`"json":{..}`, see `Command`) can't be read back as its text.
impl<'de> Deserialize<'de> for WalLine {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<WalLine, D::Error> {
        struct Line;
        impl<'de> serde::de::Visitor<'de> for Line {
            type Value = WalLine;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a recorder WAL line")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<WalLine, A::Error> {
                let (mut slot, mut isr, mut led, mut promise) = (None, None, None, None);
                while let Some(key) = map.next_key::<String>()? {
                    match key.as_str() {
                        "slot" => slot = Some(map.next_value()?),
                        "isr" => isr = Some(map.next_value()?),
                        "led" => led = Some(map.next_value()?),
                        "promise" => promise = Some(map.next_value()?),
                        _ => {
                            map.next_value::<serde::de::IgnoredAny>()?;
                        }
                    }
                }
                match (slot, isr, led, promise) {
                    (Some(slot), Some(isr), _, _) => Ok(WalLine::Isr { slot, isr }),
                    (_, _, Some(led), _) => Ok(WalLine::Led { led }),
                    (_, _, _, Some(promise)) => Ok(WalLine::Promise { promise }),
                    _ => Err(serde::de::Error::custom("data did not match any variant of WalLine")),
                }
            }
        }
        d.deserialize_map(Line)
    }
}

/// The log line for `entry` at `slot`, with its newline.  `dup` has a flag
/// per command (or none at all); it is recorded only when some flag is set.
pub fn log_line(slot: Slot, entry: &Entry, dup: &[bool]) -> Vec<u8> {
    let dup = if dup.iter().any(|&d| d) { dup.to_vec() } else { Vec::new() };
    let mut l = serde_json::to_vec(&LogLine { slot, by: entry.by, at: entry.at, cmds: &entry.cmds, dup }).expect("log lines always serialise");
    l.push(b'\n');
    l
}

/// One row of a segment's index (`log/<first>.idx`): where a slot's line
/// starts in the segment, its first command's global index and its
/// effective time.  A row is 24 bytes, little-endian, one per line.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IdxRow {
    pub offset: u64,
    pub index: u64,
    pub time: u64,
}

impl IdxRow {
    pub const BYTES: usize = 24;

    /// `rows` as an index file's bytes.
    pub fn encode(rows: &[IdxRow]) -> Vec<u8> {
        let mut out = Vec::with_capacity(rows.len() * Self::BYTES);
        for r in rows {
            out.extend_from_slice(&r.offset.to_le_bytes());
            out.extend_from_slice(&r.index.to_le_bytes());
            out.extend_from_slice(&r.time.to_le_bytes());
        }
        out
    }

    /// An index file's rows; `None` if its length isn't a whole number of rows.
    pub fn decode(bytes: &[u8]) -> Option<Vec<IdxRow>> {
        if !bytes.len().is_multiple_of(Self::BYTES) {
            return None;
        }
        let u = |b: &[u8]| u64::from_le_bytes(b.try_into().expect("8 bytes"));
        Some(bytes.as_chunks::<{ Self::BYTES }>().0.iter().map(|c| IdxRow { offset: u(&c[..8]), index: u(&c[8..16]), time: u(&c[16..]) }).collect())
    }
}

/// The WAL line for `line`, with its newline.
pub fn wal_line(line: &WalLine) -> Vec<u8> {
    let mut l = serde_json::to_vec(line).expect("WAL lines always serialise");
    l.push(b'\n');
    l
}

/// The complete lines of a line-oriented file's contents (without their
/// newlines), and the bytes they take; a torn final line is left out.
pub fn complete_lines(bytes: &[u8]) -> Result<(Vec<String>, usize), String> {
    let end = bytes.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
    let text = std::str::from_utf8(&bytes[..end]).map_err(|e| format!("not UTF-8: {e}"))?;
    Ok((text.lines().map(String::from).collect(), end))
}

/// Reads the log's lines: entries with their duplicate flags.  Any line that
/// cannot be read, or a gap in the slot numbers, is an error naming the line.
pub fn parse_log(lines: &[String]) -> Result<Vec<(Entry, Vec<bool>)>, String> {
    let mut entries = Vec::new();
    for text in lines {
        entries.push(parse_log_line(entries.len() as Slot, text)?);
    }
    Ok(entries)
}

/// Reads the log line for `slot` (line `slot + 1`, as each slot has one), so
/// a log can be read a line at a time; errors as [`parse_log`].
pub fn parse_log_line(slot: Slot, text: &str) -> Result<(Entry, Vec<bool>), String> {
    let line = slot + 1;
    let l = serde_json::from_str::<LogLine<Vec<Command>>>(text).map_err(|e| format!("line {line}: {e}"))?;
    if l.slot != slot {
        return Err(format!("line {line}: expected slot {slot}, found {}", l.slot));
    }
    Ok((Entry { by: l.by, at: l.at, cmds: l.cmds }, l.dup))
}

/// Reads a log back from its base and its segments (files of lines, each
/// starting at some slot), a line at a time: lines below the base are
/// skipped (a crash can leave them, between writing a base and deleting the
/// segments it replaces), and every other slot must follow the one before.
pub struct LogLoader {
    log: Log,
    /// The slot the next line must be for.
    expected: Slot,
    /// The line number within the segment, for errors.
    line: u64,
}

impl LogLoader {
    pub fn new(base: Base) -> LogLoader {
        LogLoader { expected: base.slot, log: Log::with_base(base), line: 0 }
    }

    /// Reads the segments from `hot.slot` on into a log whose base is `base`
    /// and whose slots below `hot.slot` are cold (on disk only).
    pub fn window(base: Base, hot: Base) -> LogLoader {
        LogLoader { expected: hot.slot, log: Log::with_bases(base, hot), line: 0 }
    }

    /// A segment whose first line is for slot `first` begins.  The first
    /// segment read may start at or below the first slot held; each later
    /// one must carry on where the log has got to.
    pub fn segment(&mut self, first: Slot) -> Result<(), String> {
        let (base, len) = (self.log.hot(), self.log.len());
        let fits = if len > base { first == len } else { first <= base };
        if !fits {
            return Err(format!("a segment starts at slot {first}, but the log has reached slot {len} (its base is {base})"));
        }
        (self.expected, self.line) = (first, 0);
        Ok(())
    }

    /// The segment's next line.
    pub fn line(&mut self, text: &str) -> Result<(), String> {
        self.line += 1;
        let line = self.line;
        let l = serde_json::from_str::<LogLine<Vec<Command>>>(text).map_err(|e| format!("line {line}: {e}"))?;
        if l.slot != self.expected {
            return Err(format!("line {line}: expected slot {}, found {}", self.expected, l.slot));
        }
        self.expected += 1;
        if l.slot >= self.log.hot() {
            self.log.push(Entry { by: l.by, at: l.at, cmds: l.cmds }, l.dup);
        }
        Ok(())
    }

    /// The slot after the last line read: where the segment read so far ends.
    pub fn end(&self) -> Slot {
        self.expected
    }

    /// The log read so far.
    pub fn log(&self) -> &Log {
        &self.log
    }

    /// Drops the entries read so far below `slot` from memory ([`Log::cool`]),
    /// so a long log can be read through with bounded memory.
    pub fn cool(&mut self, slot: Slot) {
        self.log.cool(slot, |_| false);
    }

    pub fn finish(self) -> Log {
        self.log
    }
}

/// Replays the WAL's lines (the last line for a slot wins), keeping only
/// slots at or above `len`, the log's length.  Any line that cannot be read
/// is an error naming the line.
pub fn parse_wal(lines: &[String], len: Slot) -> Result<(BTreeMap<Slot, Isr>, BTreeSet<Slot>), String> {
    let mut recorder = BTreeMap::new();
    let mut led = BTreeSet::new();
    for (k, text) in lines.iter().enumerate() {
        match serde_json::from_str::<WalLine>(text).map_err(|e| format!("line {}: {e}", k + 1))? {
            WalLine::Isr { slot, isr } => {
                recorder.insert(slot, isr);
            }
            WalLine::Led { led: slot } => {
                led.insert(slot);
            }
            WalLine::Promise { .. } => {}
        }
    }
    recorder.retain(|s, _| *s >= len);
    led.retain(|s| *s >= len);
    Ok((recorder, led))
}

/// The floor promises in the WAL's lines, in the order made (see
/// [`super::floor`]).  Lines that can't be read are [`parse_wal`]'s to report.
pub fn parse_promises(lines: &[String]) -> Vec<(u64, Slot)> {
    lines
        .iter()
        .filter_map(|text| match serde_json::from_str::<WalLine>(text) {
            Ok(WalLine::Promise { promise }) => Some(promise),
            _ => None,
        })
        .collect()
}

/// What to do to the WAL file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WalWrite {
    /// Append (buffered, like any write) this line.
    Append(Vec<u8>),
    /// Replace the whole file with these bytes at once, durably, now.  They
    /// hold everything live, including lines appended but not yet flushed,
    /// which are no longer needed.
    Rewrite(Vec<u8>),
}

/// The recorder WAL as its owner sees it: the live registers and lead marks,
/// how many lines the file holds, and what may be forgotten once the log is
/// durable.
#[derive(Clone, Debug)]
pub struct Wal {
    recorder: BTreeMap<Slot, Isr>,
    led: BTreeSet<Slot>,
    /// Floor promises still in force, oldest first (see [`super::floor`]).
    promises: Vec<(u64, Slot)>,
    /// Lines in the file, including appended ones not yet flushed.
    lines: usize,
    /// The log's length once its buffered appends are durable.
    pending_forget: Slot,
}

impl Wal {
    /// The WAL as recovered: its live state (from [`parse_wal`]), the lines
    /// the file holds, and the log's length.
    pub fn new(recorder: BTreeMap<Slot, Isr>, led: BTreeSet<Slot>, lines: usize, len: Slot) -> Wal {
        Wal { recorder, led, promises: Vec::new(), lines, pending_forget: len }
    }

    /// The floor promises recovered with the WAL, oldest first.
    pub fn with_promises(mut self, promises: Vec<(u64, Slot)>) -> Wal {
        self.promises = super::floor::merged(promises);
        self
    }

    /// This node made a floor promise.  Of those whose bound is below the
    /// log, only the latest is kept.
    pub fn save_promise(&mut self, promise: (u64, Slot)) -> WalWrite {
        match self.promises.last_mut() {
            // The same bound: the new floor replaces the old.
            Some(last) if last.1 == promise.1 => last.0 = last.0.max(promise.0),
            _ => self.promises.push(promise),
        }
        let below = self.promises.iter().filter(|(_, from)| *from < self.pending_forget).count();
        if below > 1 {
            self.promises.drain(..below - 1);
        }
        self.append(WalLine::Promise { promise })
    }

    pub fn recorder(&self) -> &BTreeMap<Slot, Isr> {
        &self.recorder
    }

    pub fn led(&self) -> &BTreeSet<Slot> {
        &self.led
    }

    /// Lines the file holds, including appended ones not yet flushed.
    pub fn lines(&self) -> usize {
        self.lines
    }

    /// A register changed.
    pub fn save_recorder(&mut self, slot: Slot, isr: &Isr) -> WalWrite {
        self.recorder.insert(slot, isr.clone());
        self.append(WalLine::Isr { slot, isr: isr.clone() })
    }

    /// This node proposes `slot` at leader priority.
    pub fn save_led(&mut self, slot: Slot) -> WalWrite {
        self.led.insert(slot);
        self.append(WalLine::Led { led: slot })
    }

    fn append(&mut self, line: WalLine) -> WalWrite {
        self.lines += 1;
        self.maybe_rewrite().map_or_else(|| WalWrite::Append(wal_line(&line)), WalWrite::Rewrite)
    }

    /// The log line for `slot` was appended (buffered).  Its state is
    /// forgotten at [`log_durable`](Self::log_durable), not before.
    pub fn appended(&mut self, slot: Slot) {
        self.pending_forget = self.pending_forget.max(slot + 1);
    }

    /// The log's appends are now durable: forgets the state of the slots
    /// they decided, and says to rewrite the file if that left it mostly stale.
    pub fn log_durable(&mut self) -> Option<Vec<u8>> {
        let len = self.pending_forget;
        let stale = self.recorder.first_key_value().is_some_and(|(s, _)| *s < len) || self.led.first().is_some_and(|s| *s < len);
        if !stale {
            return None;
        }
        self.recorder = self.recorder.split_off(&len);
        self.led = self.led.split_off(&len);
        self.maybe_rewrite()
    }

    /// The file's new contents, if it holds many stale lines.
    pub fn maybe_rewrite(&mut self) -> Option<Vec<u8>> {
        let live = self.recorder.len() + self.led.len() + self.promises.len();
        if self.lines <= 2 * live + 64 {
            return None;
        }
        Some(self.rewrite())
    }

    /// The file's new contents now, holding only what is live.
    pub fn rewrite(&mut self) -> Vec<u8> {
        let live = self.recorder.len() + self.led.len() + self.promises.len();
        let mut bytes = Vec::new();
        for (slot, isr) in &self.recorder {
            bytes.extend(wal_line(&WalLine::Isr { slot: *slot, isr: isr.clone() }));
        }
        for slot in &self.led {
            bytes.extend(wal_line(&WalLine::Led { led: *slot }));
        }
        for promise in &self.promises {
            bytes.extend(wal_line(&WalLine::Promise { promise: *promise }));
        }
        self.lines = live;
        bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pure::types::{CmdId, Proposal};

    fn isr(step: u32) -> Isr {
        let mut i = Isr::default();
        let cmd = Command { id: CmdId { node: 0, inc: 1, seq: 9 }, key: None, text: "p".into(), items: Vec::new() };
        i.record(step, Proposal { stamp: 0, priority: 1, proposer: 0, cmds: vec![cmd] });
        i
    }

    fn lines(bytes: &[u8]) -> Vec<String> {
        complete_lines(bytes).unwrap().0
    }

    #[test]
    fn lines_round_trip_and_torn_ones_are_left_out() {
        let e = Entry { at: 1_764_000_000_000, by: 2, cmds: vec![Command { id: CmdId { node: 0, inc: 1, seq: 0 }, key: None, text: "a\nb".into(), items: Vec::new() }] };
        assert!(String::from_utf8(log_line(0, &e, &[])).unwrap().contains("\"at\":1764000000000"), "the stamp is kept");
        // A line written before stamps existed reads as stamped 0.
        let old = r#"{"slot":0,"by":2,"cmds":[]}"#;
        assert_eq!(parse_log_line(0, old).unwrap().0.at, 0);
        let mut file = log_line(0, &e, &[false]);
        assert!(!String::from_utf8(file.clone()).unwrap().contains("dup"), "no duplicates, no flags");
        file.extend(log_line(1, &e, &[true]));
        let whole = file.len();
        file.extend(b"{\"slot\":2,\"by\"");
        let (ls, end) = complete_lines(&file).unwrap();
        assert_eq!(end, whole);
        assert_eq!(parse_log(&ls).unwrap(), vec![(e.clone(), vec![]), (e, vec![true])]);
        assert!(parse_log(&ls[1..]).unwrap_err().contains("expected slot 0"));
        let wal = [wal_line(&WalLine::Isr { slot: 3, isr: isr(4) }), wal_line(&WalLine::Led { led: 3 }), wal_line(&WalLine::Led { led: 1 })].concat();
        let (recorder, led) = parse_wal(&lines(&wal), 2).unwrap();
        assert_eq!((recorder.keys().copied().collect::<Vec<_>>(), led), (vec![3], BTreeSet::from([3])), "slot 1 is decided");
        assert!(parse_wal(&["{\"slot\":1}".into()], 0).unwrap_err().starts_with("line 1"));
    }

    #[test]
    fn a_json_command_reads_back_exactly_from_the_log_and_the_wal() {
        let text = r#"{"format":7,"writes":[{"n":1.0}]}"#;
        let cmd = Command { id: CmdId { node: 0, inc: 1, seq: 3 }, key: Some("k".into()), text: text.into(), items: Vec::new() };
        let e = Entry { at: 5, by: 1, cmds: vec![cmd.clone()] };
        let line = log_line(0, &e, &[]);
        assert!(String::from_utf8(line.clone()).unwrap().contains(&format!(r#""json":{text}"#)), "written as JSON");
        assert_eq!(parse_log(&lines(&line)).unwrap(), vec![(e, vec![])]);
        let mut i = Isr::default();
        i.record(4, Proposal { stamp: 0, priority: 1, proposer: 0, cmds: vec![cmd] });
        let (recorder, _) = parse_wal(&lines(&wal_line(&WalLine::Isr { slot: 0, isr: i.clone() })), 0).unwrap();
        assert_eq!(recorder.get(&0), Some(&i));
    }

    #[test]
    fn state_is_forgotten_only_once_the_log_is_durable() {
        let mut w = Wal::new(BTreeMap::new(), BTreeSet::new(), 0, 0);
        assert!(matches!(w.save_led(0), WalWrite::Append(_)));
        let mut step = 4;
        while w.lines <= 64 {
            assert!(matches!(w.save_recorder(0, &isr(step)), WalWrite::Append(_)));
            step += 1;
        }
        w.appended(0);
        assert!(w.recorder().contains_key(&0) && w.led().contains(&0), "nothing is forgotten at the append");
        let rewrite = w.log_durable().expect("forgetting slot 0 leaves the file stale");
        assert!(rewrite.is_empty() && w.recorder().is_empty() && w.led().is_empty());
        assert_eq!(w.log_durable(), None, "nothing more to forget");
    }

    #[test]
    fn a_rewrite_holds_everything_live() {
        let mut w = Wal::new(BTreeMap::new(), BTreeSet::new(), 0, 0);
        let mut last = None;
        for i in 0..200u32 {
            last = Some(w.save_recorder((i % 3) as Slot, &isr(4 + i)));
        }
        w.save_led(7);
        let Some(WalWrite::Rewrite(bytes)) = (0..100).map(|i| w.save_recorder(1, &isr(300 + i))).find(|x| matches!(x, WalWrite::Rewrite(_))) else {
            panic!("no rewrite: {last:?}")
        };
        let (recorder, led) = parse_wal(&lines(&bytes), 0).unwrap();
        assert_eq!(&recorder, w.recorder());
        assert_eq!(&led, w.led());
    }
}
