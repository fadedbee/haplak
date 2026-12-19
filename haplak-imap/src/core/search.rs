//! Whether a message matches a SEARCH. Text is compared without regard to case, in its
//! decoded form; dates are the UTC day of the arrival time, or of the `Date` field.

use super::mime::{fields, parse};
use super::selected::contains;
use super::types::Meta;
use chrono::{DateTime, NaiveDate, Utc};
use imap_codec::imap_types::core::AString;
use imap_codec::imap_types::search::SearchKey;

/// What a key is matched against. `raw` is the whole message, if the keys need it (see
/// [`needs_message`]).
pub struct Candidate<'a> {
    pub seq: u32,
    pub meta: &'a Meta,
    pub raw: Option<&'a [u8]>,
    /// The mailbox's message count and largest UID, for `*`.
    pub count: u32,
    pub last_uid: u32,
}

/// Whether any of the keys needs the message itself, not only its flags and size.
pub fn needs_message(keys: &[SearchKey<'_>]) -> bool {
    keys.iter().any(|k| match k {
        SearchKey::And(all) => needs_message(all.as_ref()),
        SearchKey::Not(k) => needs_message(std::slice::from_ref(k)),
        SearchKey::Or(a, b) => needs_message(&[(**a).clone(), (**b).clone()]),
        SearchKey::Bcc(_) | SearchKey::Body(_) | SearchKey::Cc(_) | SearchKey::From(_) | SearchKey::Header(..) | SearchKey::SentBefore(_) | SearchKey::SentOn(_) | SearchKey::SentSince(_) | SearchKey::Subject(_) | SearchKey::Text(_) | SearchKey::To(_) => true,
        _ => false,
    })
}

fn text(a: &AString<'_>) -> String {
    String::from_utf8_lossy(a.as_ref()).to_lowercase()
}

fn day(unix_secs: i64) -> NaiveDate {
    DateTime::<Utc>::from_timestamp(unix_secs, 0).unwrap_or_default().date_naive()
}

/// A header field's values (all of those with the name), raw and decoded, in lower case.
fn header(raw: &[u8], name: &str) -> String {
    let m = parse(raw);
    let root = m.root_part();
    let mut out = String::new();
    for (n, field) in fields(root.raw_headers()) {
        if n.eq_ignore_ascii_case(name) {
            out.push_str(&String::from_utf8_lossy(field).to_lowercase());
        }
    }
    for h in root.headers().all(name) {
        out.push_str(&format!("{:?}", h.value()).to_lowercase());
    }
    out
}

/// The text of the message's body parts, decoded, in lower case.
fn body(raw: &[u8]) -> String {
    let m = parse(raw);
    let mut out = String::new();
    for part in m.text_body().chain(m.html_body()) {
        if let Some(t) = part.text() {
            out.push_str(&t.to_lowercase());
            out.push('\n');
        }
    }
    out
}

fn sent_day(raw: &[u8]) -> Option<NaiveDate> {
    parse(raw).date().map(|d| day(d.to_timestamp()))
}

/// Whether the candidate matches every key.
pub fn matches_all(keys: &[SearchKey<'_>], c: &Candidate<'_>) -> bool {
    keys.iter().all(|k| matches(k, c))
}

pub fn matches(key: &SearchKey<'_>, c: &Candidate<'_>) -> bool {
    let f = &c.meta.flags;
    let raw = c.raw.unwrap_or_default();
    let has = |name: &str, a: &AString<'_>| header(raw, name).contains(&text(a));
    match key {
        SearchKey::And(all) => all.as_ref().iter().all(|k| matches(k, c)),
        SearchKey::Not(k) => !matches(k, c),
        SearchKey::Or(a, b) => matches(a, c) || matches(b, c),
        SearchKey::SequenceSet(set) => contains(set, c.seq, c.count),
        SearchKey::Uid(set) => contains(set, c.meta.uid, c.last_uid),
        SearchKey::All | SearchKey::Old => true,
        SearchKey::New | SearchKey::Recent => false,
        SearchKey::Answered => f.answered,
        SearchKey::Unanswered => !f.answered,
        SearchKey::Deleted => f.deleted,
        SearchKey::Undeleted => !f.deleted,
        SearchKey::Draft => f.draft,
        SearchKey::Undraft => !f.draft,
        SearchKey::Flagged => f.flagged,
        SearchKey::Unflagged => !f.flagged,
        SearchKey::Seen => f.seen,
        SearchKey::Unseen => !f.seen,
        SearchKey::Keyword(k) => f.has_keyword(k.inner()),
        SearchKey::Unkeyword(k) => !f.has_keyword(k.inner()),
        SearchKey::Larger(n) => c.meta.size > *n,
        SearchKey::Smaller(n) => c.meta.size < *n,
        SearchKey::Before(d) => day(c.meta.internal_date) < *d.as_ref(),
        SearchKey::On(d) => day(c.meta.internal_date) == *d.as_ref(),
        SearchKey::Since(d) => day(c.meta.internal_date) >= *d.as_ref(),
        SearchKey::SentBefore(d) => sent_day(raw).is_some_and(|s| s < *d.as_ref()),
        SearchKey::SentOn(d) => sent_day(raw).is_some_and(|s| s == *d.as_ref()),
        SearchKey::SentSince(d) => sent_day(raw).is_some_and(|s| s >= *d.as_ref()),
        SearchKey::From(a) => has("From", a),
        SearchKey::To(a) => has("To", a),
        SearchKey::Cc(a) => has("Cc", a),
        SearchKey::Bcc(a) => has("Bcc", a),
        SearchKey::Subject(a) => has("Subject", a),
        SearchKey::Header(name, a) => {
            let name = String::from_utf8_lossy(name.as_ref()).into_owned();
            // An empty value matches any message with the field.
            fields(parse(raw).root_part().raw_headers()).iter().any(|(n, _)| n.eq_ignore_ascii_case(&name)) && has(&name, a)
        }
        SearchKey::Body(a) => body(raw).contains(&text(a)),
        SearchKey::Text(a) => {
            let t = text(a);
            String::from_utf8_lossy(parse(raw).root_part().raw_headers()).to_lowercase().contains(&t) || body(raw).contains(&t)
        }
        SearchKey::ModSequence { modseq, .. } => c.meta.modseq >= *modseq,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::types::Flags;
    use imap_codec::CommandCodec;
    use imap_codec::decode::Decoder;
    use imap_codec::imap_types::command::CommandBody;

    /// The keys of `SEARCH` with these criteria.
    fn keys(criteria: &str) -> Vec<SearchKey<'static>> {
        let line = format!("a SEARCH {criteria}\r\n");
        let (_, command) = CommandCodec::default().decode(line.as_bytes()).unwrap_or_else(|e| panic!("{criteria}: {e:?}"));
        match command.body {
            CommandBody::Search { criteria, .. } => criteria.into_iter().map(imap_codec::imap_types::IntoStatic::into_static).collect(),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn messages_are_matched() {
        let raw = b"From: =?utf-8?q?J=C3=B6rg?= <jorg@example.com>\r\nSubject: Quarterly report\r\nDate: Tue, 1 Dec 2026 10:00:00 +0000\r\nX-Tag: blue\r\n\r\nThe numbers are GOOD.\r\n";
        let meta = Meta { uid: 5, flags: Flags { seen: true, keywords: vec!["$Forwarded".into()], ..Flags::default() }, modseq: 40, size: 200, internal_date: 1_796_000_000 };
        let c = Candidate { seq: 2, meta: &meta, raw: Some(raw), count: 3, last_uid: 9 };
        let yes = |criteria: &str| matches_all(&keys(criteria), &c);
        for criteria in ["SEEN UNFLAGGED", "CHARSET UTF-8 FROM {5+}\r\njörg", "FROM JORG@example", "SUBJECT REPORT", "BODY good", "TEXT quarterly", "HEADER X-Tag BLUE", "HEADER X-Tag \"\"", "KEYWORD $forwarded", "LARGER 100 SMALLER 300", "OR FLAGGED UID 5", "2", "UID 4:*", "NOT DELETED", "SENTON 1-Dec-2026", "SINCE 1-Jan-2026", "MODSEQ 40", "OLD"] {
            assert!(yes(criteria), "{criteria}");
        }
        for criteria in ["UNSEEN", "FROM ann", "BODY bad", "HEADER X-Other \"\"", "SENTBEFORE 1-Dec-2026", "3", "NEW", "MODSEQ 41", "NOT UID 5"] {
            assert!(!yes(criteria), "{criteria}");
        }
        assert!(!needs_message(&keys("SEEN UID 1:* NOT LARGER 5")));
        assert!(needs_message(&keys("OR SEEN NOT BODY x")));
    }
}
