//! LiveView uploads, the pure part: an upload's config, its entries (the
//! files chosen) and their states, the checks against the limits, and the
//! binary frames file chunks arrive in.
//!
//! The protocol, as the LiveView client speaks it:
//!
//! 1. The view allows an upload; `<.live_file_input>` renders its input,
//!    carrying the upload's ref (also the input's id) and accepted types.
//! 2. When files are chosen, the form's `phx-change` event carries each
//!    file's name, size and type ([`EntryMeta`]) under `uploads`, and the
//!    entries are checked ([`Upload::sync`]).
//! 3. On submit (or at once, with `auto_upload`), the client sends a
//!    preflight (`allow_upload`): the server answers each accepted entry
//!    with a token ([`Upload::preflight`]).
//! 4. For each entry the client joins `lvu:<entry ref>` with its token and
//!    pushes the file as binary frames ([`decode_binary`]), then `progress`
//!    events ([`Upload::progress`]).
//! 5. At 100%, the entry's writer finishes (storing it wherever the writer
//!    puts files); the view consumes it on submit.

use haplak_message::Message;
use serde_json::{json, Value};

/// An upload's limits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UploadConfig {
    /// Extensions (`.png`) or media types (`image/png`, `image/*`); empty
    /// accepts anything.
    pub accept: Vec<String>,
    pub max_entries: usize,
    pub max_file_size: u64,
    /// Bytes per binary frame the client sends.
    pub chunk_size: usize,
    pub chunk_timeout_ms: u64,
    /// Upload as soon as files are chosen, not on submit.
    pub auto_upload: bool,
}

impl Default for UploadConfig {
    fn default() -> Self {
        UploadConfig { accept: Vec::new(), max_entries: 1, max_file_size: 8_000_000, chunk_size: 64_000, chunk_timeout_ms: 10_000, auto_upload: false }
    }
}

/// A chosen file, as the client describes it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EntryMeta {
    pub entry_ref: String,
    pub name: String,
    pub size: u64,
    pub media_type: String,
}

impl EntryMeta {
    /// One entry of the client's `uploads` or preflight payload.
    pub fn from_json(v: &Value) -> Option<EntryMeta> {
        Some(EntryMeta {
            entry_ref: v["ref"].as_str()?.to_string(),
            name: v["name"].as_str().unwrap_or("").to_string(),
            size: v["size"].as_u64().unwrap_or(0),
            media_type: v["type"].as_str().unwrap_or("").to_string(),
        })
    }
}

/// Where an entry stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EntryState {
    /// Chosen, not yet preflighted.
    Chosen,
    /// Preflighted: chunks are arriving.
    Uploading,
    /// All of it arrived; the writer is finishing (storing it).
    Storing,
    /// Finished: ready to consume.
    Stored,
    /// Failed, for this reason.
    Failed(Message),
}

/// One file of an upload.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub meta: EntryMeta,
    /// The upload's ref (the file input's id), for `<.live_img_preview>`.
    pub upload_ref: String,
    /// 0 to 100, as the client reports it.
    pub progress: u8,
    /// Why it can't be uploaded (too large, not accepted, too many).
    pub errors: Vec<Message>,
    pub preflighted: bool,
    pub state: EntryState,
}

impl Entry {
    pub fn valid(&self) -> bool {
        self.errors.is_empty() && !matches!(self.state, EntryState::Failed(_))
    }

    /// Whether the client has sent all of it.
    pub fn done(&self) -> bool {
        self.progress >= 100
    }

    /// What to show for it: its first error, or how far it has got.
    pub fn status(&self) -> Message {
        if let Some(e) = self.errors.first() {
            return e.clone();
        }
        match &self.state {
            EntryState::Chosen => Message::new("view-upload-ready"),
            EntryState::Uploading => Message::new("view-upload-progress").arg("percent", self.progress),
            EntryState::Storing => Message::new("view-upload-storing"),
            EntryState::Stored => Message::new("view-upload-stored"),
            EntryState::Failed(why) => why.clone(),
        }
    }
}

/// An upload: its name, ref, config and entries.
#[derive(Clone, Debug)]
pub struct Upload {
    pub name: String,
    pub upload_ref: String,
    pub config: UploadConfig,
    pub entries: Vec<Entry>,
}

/// Whether a file named `name`, of `media_type`, is accepted.
pub fn accepts(accept: &[String], name: &str, media_type: &str) -> bool {
    if accept.is_empty() {
        return true;
    }
    let name = name.to_ascii_lowercase();
    let media = media_type.to_ascii_lowercase();
    accept.iter().any(|a| {
        let a = a.to_ascii_lowercase();
        if let Some(ext) = a.strip_prefix('.') {
            name.rsplit_once('.').is_some_and(|(_, e)| e == ext)
        } else if let Some(prefix) = a.strip_suffix("/*") {
            media.split('/').next() == Some(prefix)
        } else {
            a == media
        }
    })
}

/// Bytes as people say them ("8 MB", "512 kB"), in the largest unit
/// that shows them exactly.
pub fn size(bytes: u64) -> Message {
    match bytes {
        b if b >= 1_000_000 && b % 1_000_000 == 0 => Message::new("view-size-mb").arg("n", b / 1_000_000),
        b if b >= 1_000 && b % 1_000 == 0 => Message::new("view-size-kb").arg("n", b / 1_000),
        b => Message::new("view-size-bytes").arg("n", b),
    }
}

impl Upload {
    pub fn new(name: &str, upload_ref: String, config: UploadConfig) -> Self {
        Upload { name: name.into(), upload_ref, config, entries: Vec::new() }
    }

    fn check(&self, m: &EntryMeta, index: usize) -> Vec<Message> {
        let mut errors = Vec::new();
        if index >= self.config.max_entries {
            errors.push(Message::new("view-upload-too-many").arg("max", self.config.max_entries));
        }
        if m.size > self.config.max_file_size {
            errors.push(Message::new("view-upload-too-large").arg("size", size(self.config.max_file_size)));
        }
        if !accepts(&self.config.accept, &m.name, &m.media_type) {
            errors.push(Message::new("view-upload-not-accepted").arg("types", self.config.accept.join(", ")));
        }
        errors
    }

    /// The files the client has chosen now (from a `phx-change`): entries
    /// it no longer has go, new ones are checked, and the rest keep their
    /// state.
    pub fn sync(&mut self, metas: &[EntryMeta]) {
        let mut entries = Vec::with_capacity(metas.len());
        for (i, m) in metas.iter().enumerate() {
            let entry = match self.entries.iter().position(|e| e.meta.entry_ref == m.entry_ref) {
                Some(k) => self.entries.remove(k),
                None => Entry { meta: m.clone(), upload_ref: self.upload_ref.clone(), progress: 0, errors: Vec::new(), preflighted: false, state: EntryState::Chosen },
            };
            entries.push((i, entry));
        }
        self.entries = entries
            .into_iter()
            .map(|(i, mut e)| {
                if e.state == EntryState::Chosen {
                    e.errors = self.check(&e.meta, i);
                }
                e
            })
            .collect();
    }

    /// A preflight: the entries to upload (each checked again, as the
    /// client may skip the change event), marked preflighted, and the
    /// errors of the rest, as `(entry ref, reason)`.
    pub fn preflight(&mut self, metas: &[EntryMeta]) -> (Vec<EntryMeta>, Vec<(String, Message)>) {
        let known: Vec<EntryMeta> = self.entries.iter().map(|e| e.meta.clone()).collect();
        let mut all = known;
        for m in metas {
            if !all.iter().any(|k| k.entry_ref == m.entry_ref) {
                all.push(m.clone());
            }
        }
        self.sync(&all);
        let mut ok = Vec::new();
        let mut errors = Vec::new();
        for e in &mut self.entries {
            if !metas.iter().any(|m| m.entry_ref == e.meta.entry_ref) {
                continue;
            }
            if e.errors.is_empty() {
                e.preflighted = true;
                e.state = EntryState::Uploading;
                ok.push(e.meta.clone());
            } else {
                errors.push((e.meta.entry_ref.clone(), e.errors[0].clone()));
            }
        }
        (ok, errors)
    }

    pub fn entry_mut(&mut self, entry_ref: &str) -> Option<&mut Entry> {
        self.entries.iter_mut().find(|e| e.meta.entry_ref == entry_ref)
    }

    /// A `progress` event: a percentage, or `{"error": reason}`.  True when
    /// the entry has just reached 100%.
    pub fn progress(&mut self, entry_ref: &str, progress: &Value) -> bool {
        let Some(e) = self.entry_mut(entry_ref) else { return false };
        if let Some(why) = progress.get("error") {
            e.state = EntryState::Failed(Message::new("view-upload-failed").arg("why", why.as_str().unwrap_or("?")));
            return false;
        }
        let p = progress.as_u64().unwrap_or(0).min(100) as u8;
        let reached = p >= 100 && e.progress < 100;
        e.progress = e.progress.max(p);
        if reached && e.state == EntryState::Uploading {
            e.state = EntryState::Storing;
        }
        reached
    }

    pub fn cancel(&mut self, entry_ref: &str) {
        self.entries.retain(|e| e.meta.entry_ref != entry_ref);
    }

    /// Whether some entry is still on its way (uploading or storing).
    pub fn in_progress(&self) -> bool {
        self.entries.iter().any(|e| matches!(e.state, EntryState::Uploading | EntryState::Storing))
    }

    /// The comma-separated refs for the file input's attributes.
    pub fn refs(&self, pick: impl Fn(&Entry) -> bool) -> String {
        self.entries.iter().filter(|e| pick(e)).map(|e| e.meta.entry_ref.as_str()).collect::<Vec<_>>().join(",")
    }

    /// The preflight reply's `config`.
    pub fn config_json(&self) -> Value {
        json!({
            "chunk_size": self.config.chunk_size,
            "chunk_timeout": self.config.chunk_timeout_ms,
            "max_entries": self.config.max_entries,
            "max_file_size": self.config.max_file_size,
        })
    }
}

/// A binary frame from the client (Phoenix's V2 serializer): a push of
/// `payload` bytes to `topic`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BinaryPush {
    pub join_ref: String,
    pub msg_ref: String,
    pub topic: String,
    pub event: String,
    pub payload: Vec<u8>,
}

/// Decodes a binary push: kind 0, the lengths of the join ref, ref,
/// topic and event (one byte each), then those, then the payload.
pub fn decode_binary(b: &[u8]) -> Option<BinaryPush> {
    if b.len() < 5 || b[0] != 0 {
        return None;
    }
    let lens = [b[1] as usize, b[2] as usize, b[3] as usize, b[4] as usize];
    let mut at = 5;
    let mut fields = Vec::with_capacity(4);
    for len in lens {
        let s = std::str::from_utf8(b.get(at..at + len)?).ok()?.to_string();
        fields.push(s);
        at += len;
    }
    let event = fields.pop()?;
    let topic = fields.pop()?;
    let msg_ref = fields.pop()?;
    let join_ref = fields.pop()?;
    Some(BinaryPush { join_ref, msg_ref, topic, event, payload: b[at..].to_vec() })
}

/// Encodes a binary push (for the test client).
pub fn encode_binary(p: &BinaryPush) -> Vec<u8> {
    let mut b = vec![0, p.join_ref.len() as u8, p.msg_ref.len() as u8, p.topic.len() as u8, p.event.len() as u8];
    for s in [&p.join_ref, &p.msg_ref, &p.topic, &p.event] {
        b.extend_from_slice(s.as_bytes());
    }
    b.extend_from_slice(&p.payload);
    b
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(r: &str, name: &str, size: u64, t: &str) -> EntryMeta {
        EntryMeta { entry_ref: r.into(), name: name.into(), size, media_type: t.into() }
    }

    #[test]
    fn files_are_checked_against_the_limits() {
        let cfg = UploadConfig { accept: vec![".png".into(), "image/jpeg".into(), "application/*".into()], max_entries: 2, max_file_size: 1000, ..UploadConfig::default() };
        let mut u = Upload::new("photo", "phx-1".into(), cfg);
        u.sync(&[meta("0", "a.PNG", 10, "image/png"), meta("1", "b.gif", 10, "image/gif"), meta("2", "c.jpg", 2000, "image/jpeg"), meta("3", "d.pdf", 5, "application/pdf")]);
        let en = crate::core::i18n::Lang::default();
        let errs: Vec<Vec<String>> = u.entries.iter().map(|e| e.errors.iter().map(|m| en.t(m)).collect()).collect();
        assert!(errs[0].is_empty());
        assert!(errs[1][0].contains("not an accepted type"));
        assert!(errs[2].iter().any(|e| e.contains("too many")) && errs[2].iter().any(|e| e.contains("at most 1 kB")), "{errs:?}");
        assert!(errs[3][0].contains("too many files: at most 2"));
        // Removing one keeps the others' state.
        u.entries[0].progress = 40;
        u.sync(&[meta("0", "a.PNG", 10, "image/png")]);
        assert_eq!((u.entries.len(), u.entries[0].progress), (1, 40));
        assert!(accepts(&[], "x", ""));
        assert_eq!(en.t(&size(8_000_000)), "8 MB");
        assert_eq!(en.t(&size(1_500_000)), "1,500 kB");
        assert_eq!(en.t(&size(1)), "1 byte");
    }

    #[test]
    fn preflight_progress_and_storing() {
        let mut u = Upload::new("doc", "phx-2".into(), UploadConfig { max_entries: 1, ..UploadConfig::default() });
        let (ok, errors) = u.preflight(&[meta("0", "a.pdf", 10, "application/pdf"), meta("1", "b.pdf", 10, "application/pdf")]);
        assert_eq!((ok.len(), errors.len()), (1, 1));
        assert_eq!(errors[0].1.key, "view-upload-too-many");
        assert_eq!(u.entries[0].state, EntryState::Uploading);
        assert!(u.in_progress());
        assert!(!u.progress("0", &json!(50)));
        assert!(u.progress("0", &json!(100)), "100% now");
        assert!(!u.progress("0", &json!(100)), "only once");
        assert_eq!(crate::core::i18n::Lang::default().t(&u.entries[0].status()), "storing on other nodes");
        u.entries[0].state = EntryState::Stored;
        assert!(!u.in_progress());
        assert_eq!(u.refs(|e| e.preflighted), "0");
        u.progress("1", &json!({"error": "too_large"}));
        assert_eq!(u.entries[1].state, EntryState::Failed(Message::new("view-upload-failed").arg("why", "too_large")));
    }

    #[test]
    fn binary_pushes_round_trip() {
        let p = BinaryPush { join_ref: "5".into(), msg_ref: "12".into(), topic: "lvu:0".into(), event: "chunk".into(), payload: vec![0, 255, 7] };
        assert_eq!(decode_binary(&encode_binary(&p)), Some(p.clone()));
        let mut bad = encode_binary(&p);
        bad[0] = 1;
        assert_eq!(decode_binary(&bad), None, "not a push");
        assert_eq!(decode_binary(&[0, 9, 0, 0, 0]), None, "fields run past the end");
    }
}
