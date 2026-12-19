//! What a [`Store`](crate::server::Store) says of mailboxes and messages.

use imap_codec::imap_types::core::Atom;
use imap_codec::imap_types::flag::{Flag, FlagFetch, FlagNameAttribute};

/// A message's marks. `\Recent` isn't kept (IMAP4rev2 has dropped it).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Flags {
    pub seen: bool,
    pub answered: bool,
    pub flagged: bool,
    pub deleted: bool,
    pub draft: bool,
    /// Others: `$Forwarded`, `$Junk`, and clients' own. Compared without regard to case.
    pub keywords: Vec<String>,
}

/// The most keywords a message may have, and the longest one.
pub const MAX_KEYWORDS: usize = 50;
pub const MAX_KEYWORD_LEN: usize = 100;

impl Flags {
    /// As IMAP's flags.
    pub fn imap(&self) -> Vec<FlagFetch<'static>> {
        let mut all = Vec::new();
        for (on, flag) in [(self.seen, Flag::Seen), (self.answered, Flag::Answered), (self.flagged, Flag::Flagged), (self.deleted, Flag::Deleted), (self.draft, Flag::Draft)] {
            if on {
                all.push(FlagFetch::Flag(flag));
            }
        }
        for k in &self.keywords {
            if let Ok(atom) = Atom::try_from(k.clone()) {
                all.push(FlagFetch::Flag(Flag::Keyword(atom)));
            }
        }
        all
    }

    /// Whether it has `flag`.
    pub fn has(&self, flag: &Flag) -> bool {
        match flag {
            Flag::Seen => self.seen,
            Flag::Answered => self.answered,
            Flag::Flagged => self.flagged,
            Flag::Deleted => self.deleted,
            Flag::Draft => self.draft,
            Flag::Keyword(k) => self.has_keyword(k.inner()),
            Flag::Extension(_) => false,
        }
    }

    pub fn has_keyword(&self, k: &str) -> bool {
        self.keywords.iter().any(|mine| mine.eq_ignore_ascii_case(k))
    }

    /// Sets or clears `flag`. Unknown system flags are ignored; keywords past the limits too.
    pub fn set(&mut self, flag: &Flag, on: bool) {
        match flag {
            Flag::Seen => self.seen = on,
            Flag::Answered => self.answered = on,
            Flag::Flagged => self.flagged = on,
            Flag::Deleted => self.deleted = on,
            Flag::Draft => self.draft = on,
            Flag::Keyword(k) if on => {
                let k = k.inner();
                if !self.has_keyword(k) && self.keywords.len() < MAX_KEYWORDS && k.len() <= MAX_KEYWORD_LEN {
                    self.keywords.push(k.to_string());
                }
            }
            Flag::Keyword(k) => self.keywords.retain(|mine| !mine.eq_ignore_ascii_case(k.inner())),
            Flag::Extension(_) => {}
        }
    }

    /// Made of these flags alone.
    pub fn of(flags: &[Flag]) -> Flags {
        let mut made = Flags::default();
        for f in flags {
            made.set(f, true);
        }
        made
    }
}

/// How a STORE changes flags.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Replace,
    Add,
    Remove,
}

/// Changes `flags` as a STORE does.
pub fn apply(flags: &Flags, op: Op, given: &[Flag]) -> Flags {
    let mut next = match op {
        Op::Replace => Flags::default(),
        _ => flags.clone(),
    };
    for f in given {
        next.set(f, op != Op::Remove);
    }
    next
}

/// A message in a mailbox, as far as listing it goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Meta {
    pub uid: u32,
    pub flags: Flags,
    /// When it last changed.
    pub modseq: u64,
    /// In bytes, as served.
    pub size: u32,
    /// When it arrived, in seconds since 1970.
    pub internal_date: i64,
}

/// What a mailbox is for (RFC 6154).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Special {
    Inbox,
    Drafts,
    Sent,
    Archive,
    Junk,
    Trash,
}

impl Special {
    /// Its attribute in a LIST, if it has one.
    pub fn attribute(self) -> Option<FlagNameAttribute<'static>> {
        let name = match self {
            Special::Inbox => return None,
            Special::Drafts => "Drafts",
            Special::Sent => "Sent",
            Special::Archive => "Archive",
            Special::Junk => "Junk",
            Special::Trash => "Trash",
        };
        Some(FlagNameAttribute::from(Atom::try_from(name).expect("an atom")))
    }
}

/// A mailbox.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MailboxInfo {
    /// Never used for another mailbox: its UIDVALIDITY.
    pub id: u32,
    /// Its path, in UTF-8, with [`SEPARATOR`](super::names::SEPARATOR) between its parts.
    /// The inbox is `INBOX`.
    pub name: String,
    pub special: Option<Special>,
    pub uid_next: u32,
    pub total: u32,
    pub unseen: u32,
    /// The highest modseq of anything in it.
    pub highest_modseq: u64,
}

/// What has happened in a mailbox since a modseq: messages added or changed, and the UIDs of
/// those that left.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Changes {
    pub changed: Vec<Meta>,
    pub gone: Vec<u32>,
}
