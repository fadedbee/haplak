//! The mailbox a session has selected, as the client knows it: its messages in UID order,
//! whose positions are their sequence numbers. Changes made elsewhere are taken in with
//! [`Selected::absorb`], which says what to tell the client; a message that has gone keeps its
//! place until the client may be told (never during FETCH, STORE or SEARCH, RFC 3501 7.4.1).

use super::types::{Changes, MailboxInfo, Meta};
use imap_codec::imap_types::sequence::{SeqOrUid, Sequence, SequenceSet};
use std::collections::BTreeSet;

pub struct Selected {
    pub info: MailboxInfo,
    pub read_only: bool,
    messages: Vec<Meta>,
    /// The highest modseq the client has been told of.
    pub modseq: u64,
    /// UIDs that have gone, not yet told.
    gone: BTreeSet<u32>,
}

/// What to tell the client.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Told {
    /// This sequence number has gone (each moves those after it down by one).
    Expunge(u32),
    /// These UIDs have gone (QRESYNC's VANISHED).
    Vanished(Vec<u32>),
    Exists(u32),
    /// A message's flags (and modseq) have changed: its sequence number.
    Flags(u32),
}

/// A sequence number or UID too large: `BAD`.
#[derive(Debug, PartialEq, Eq)]
pub struct NoSuchMessage;

/// The numbers a sequence set covers, as inclusive ranges: `*` is `largest`, and a range's
/// ends may be either way round.
pub fn ranges(set: &SequenceSet, largest: u32) -> Vec<(u32, u32)> {
    let value = |v: &SeqOrUid| match v {
        SeqOrUid::Value(n) => n.get(),
        SeqOrUid::Asterisk => largest,
    };
    set.0.as_ref().iter().map(|s| match s {
        Sequence::Single(v) => (value(v), value(v)),
        Sequence::Range(a, b) => (value(a).min(value(b)), value(a).max(value(b))),
    }).collect()
}

/// Whether `n` is in a set whose `*` is `largest`.
pub fn contains(set: &SequenceSet, n: u32, largest: u32) -> bool {
    ranges(set, largest).iter().any(|(lo, hi)| (*lo..=*hi).contains(&n))
}

impl Selected {
    /// `messages` in any order.
    pub fn new(info: MailboxInfo, mut messages: Vec<Meta>, read_only: bool) -> Selected {
        messages.sort_by_key(|m| m.uid);
        messages.dedup_by_key(|m| m.uid);
        let modseq = info.highest_modseq.max(messages.iter().map(|m| m.modseq).max().unwrap_or(0));
        Selected { info, read_only, messages, modseq, gone: BTreeSet::new() }
    }

    pub fn len(&self) -> u32 {
        self.messages.len() as u32
    }

    pub fn is_empty(&self) -> bool {
        self.messages.is_empty()
    }

    pub fn messages(&self) -> &[Meta] {
        &self.messages
    }

    /// The message at sequence number `seq`.
    pub fn at(&self, seq: u32) -> Option<&Meta> {
        self.messages.get((seq as usize).checked_sub(1)?)
    }

    pub fn seq_of(&self, uid: u32) -> Option<u32> {
        self.messages.binary_search_by_key(&uid, |m| m.uid).ok().map(|i| i as u32 + 1)
    }

    /// The largest UID, or 0.
    pub fn last_uid(&self) -> u32 {
        self.messages.last().map_or(0, |m| m.uid)
    }

    /// Whether the message with `uid` has gone, though the client hasn't been told.
    pub fn is_gone(&self, uid: u32) -> bool {
        self.gone.contains(&uid)
    }

    /// The sequence numbers a set names, in order, each once. With `uid`, numbers that aren't
    /// UIDs of messages here are passed over, as RFC 3501 asks; without, one past the end is
    /// refused.
    pub fn resolve(&self, set: &SequenceSet, uid: bool) -> Result<Vec<u32>, NoSuchMessage> {
        let mut seqs = BTreeSet::new();
        if uid {
            for (lo, hi) in ranges(set, self.last_uid()) {
                let start = self.messages.partition_point(|m| m.uid < lo);
                let end = self.messages.partition_point(|m| m.uid <= hi);
                seqs.extend((start..end).map(|i| i as u32 + 1));
            }
        } else {
            for (lo, hi) in ranges(set, self.len()) {
                if hi > self.len() || lo == 0 {
                    return Err(NoSuchMessage);
                }
                seqs.extend(lo..=hi);
            }
        }
        Ok(seqs.into_iter().collect())
    }

    /// Updates a message the session itself changed, without telling. The modseq the client
    /// has heard of stays where it was, as changes made elsewhere may lie beneath this one.
    pub fn update(&mut self, meta: Meta) {
        if let Some(seq) = self.seq_of(meta.uid) {
            self.messages[seq as usize - 1] = meta;
        }
    }

    /// Takes in what has changed. Gone messages are told only if `may_expunge`, as VANISHED
    /// with `vanished` (QRESYNC); new messages, and changed flags, at once. A changed message
    /// is told only if its flags differ from what the client knows, or with `modseqs`
    /// (CONDSTORE), if its modseq does.
    pub fn absorb(&mut self, changes: Changes, highest: u64, may_expunge: bool, vanished: bool, modseqs: bool) -> Vec<Told> {
        let mut told = Vec::new();
        let here: Vec<u32> = changes.gone.iter().copied().filter(|uid| self.seq_of(*uid).is_some()).collect();
        self.gone.extend(here);
        if may_expunge {
            told.extend(self.expunge_told(vanished));
        }
        let before = self.len();
        let mut changed = Vec::new();
        for meta in changes.changed {
            self.modseq = self.modseq.max(meta.modseq);
            match self.seq_of(meta.uid) {
                Some(seq) => {
                    let known = &mut self.messages[seq as usize - 1];
                    if known.flags != meta.flags || (modseqs && known.modseq != meta.modseq) {
                        changed.push(meta.uid);
                    }
                    *known = meta;
                }
                // Only a message newer than any here is new: one older has gone already.
                None if meta.uid > self.last_uid() && !self.gone.contains(&meta.uid) => self.messages.push(meta),
                None => {}
            }
        }
        self.modseq = self.modseq.max(highest);
        if self.len() != before {
            told.push(Told::Exists(self.len()));
        }
        told.extend(changed.into_iter().filter_map(|uid| self.seq_of(uid)).map(Told::Flags));
        told
    }

    /// Removes the gone messages, saying so.
    pub fn expunge_told(&mut self, vanished: bool) -> Vec<Told> {
        if self.gone.is_empty() {
            return Vec::new();
        }
        let gone = std::mem::take(&mut self.gone);
        let mut told = Vec::new();
        // Highest first, so that each number is right when it's told.
        for uid in gone.iter().rev() {
            if let Some(seq) = self.seq_of(*uid) {
                self.messages.remove(seq as usize - 1);
                if !vanished {
                    told.push(Told::Expunge(seq));
                }
            }
        }
        if vanished {
            told.push(Told::Vanished(gone.into_iter().collect()));
        }
        told
    }

    /// Marks these as gone, as the session's own EXPUNGE or MOVE did: told at once.
    pub fn remove(&mut self, uids: &[u32], vanished: bool) -> Vec<Told> {
        let here: Vec<u32> = uids.iter().copied().filter(|uid| self.seq_of(*uid).is_some()).collect();
        self.gone.extend(here);
        self.expunge_told(vanished)
    }
}

/// UIDs as a compact set: `1:3,7`.
pub fn uid_ranges(uids: &[u32]) -> Vec<(u32, u32)> {
    let mut sorted = uids.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    let mut out: Vec<(u32, u32)> = Vec::new();
    for u in sorted {
        match out.last_mut() {
            Some((_, hi)) if *hi + 1 == u => *hi = u,
            _ => out.push((u, u)),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::types::Flags;

    fn meta(uid: u32, modseq: u64) -> Meta {
        Meta { uid, flags: Flags::default(), modseq, size: 10, internal_date: 0 }
    }

    fn info() -> MailboxInfo {
        MailboxInfo { id: 1, name: "INBOX".into(), special: None, uid_next: 20, total: 4, unseen: 4, highest_modseq: 9 }
    }

    fn set(text: &str) -> SequenceSet {
        SequenceSet::try_from(text).unwrap()
    }

    #[test]
    fn numbers_are_resolved() {
        let s = Selected::new(info(), vec![meta(7, 1), meta(3, 2), meta(10, 3), meta(15, 4)], false);
        assert_eq!(s.resolve(&set("2:*"), false), Ok(vec![2, 3, 4]));
        assert_eq!(s.resolve(&set("4:2"), false), Ok(vec![2, 3, 4]));
        assert_eq!(s.resolve(&set("5"), false), Err(NoSuchMessage));
        assert_eq!(s.resolve(&set("8:12,1:3"), true), Ok(vec![1, 3]));
        // A UID range with * always includes the last message.
        assert_eq!(s.resolve(&set("100:*"), true), Ok(vec![4]));
        assert_eq!(s.resolve(&set("1:4294967295"), true), Ok(vec![1, 2, 3, 4]));
        assert_eq!(uid_ranges(&[7, 3, 4, 5, 9]), [(3, 5), (7, 7), (9, 9)]);
    }

    #[test]
    fn changes_are_told_when_they_may_be() {
        let mut s = Selected::new(info(), vec![meta(3, 1), meta(7, 2), meta(10, 3)], false);
        let seen = Meta { flags: Flags { seen: true, ..Flags::default() }, ..meta(10, 12) };
        // During a FETCH: the gone message keeps its place; the new one and the flags are told.
        let told = s.absorb(Changes { changed: vec![seen.clone(), meta(11, 13), meta(7, 14)], gone: vec![3] }, 14, false, false, false);
        assert_eq!(told, [Told::Exists(4), Told::Flags(3)], "7's flags are as they were");
        assert_eq!((s.seq_of(3), s.is_gone(3), s.modseq), (Some(1), true, 14));
        // Later, it's told, and the numbers move down.
        assert_eq!(s.expunge_told(false), [Told::Expunge(1)]);
        assert_eq!(s.seq_of(10), Some(2));
        // With CONDSTORE, a new modseq alone is told; with QRESYNC, gone ones are VANISHED.
        let told = s.absorb(Changes { changed: vec![meta(7, 15)], gone: vec![11, 99] }, 15, true, true, true);
        assert_eq!(told, [Told::Vanished(vec![11]), Told::Flags(1)]);
        assert_eq!(s.len(), 2);
        assert_eq!(s.remove(&[7, 10], false), [Told::Expunge(2), Told::Expunge(1)]);
        assert!(s.is_empty());
    }
}
