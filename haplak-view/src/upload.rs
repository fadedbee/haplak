//! LiveView uploads: where a file's chunks go ([`UploadWriter`], made per
//! file by a [`MakeWriter`]), the upload's shared state ([`UploadRef`],
//! which a view keeps to render), and the components that show it.  The
//! protocol and the checks are in [`crate::pure::upload`]; the socket's side
//! is in [`crate::server`].

use crate::pure::external::External;
use crate::pure::html::escape;
use crate::pure::template::{RenderContext, Template};
use haplak_message::Message;
use haplak_view_macros::Component;
use crate::pure::rendered::{Dynamic, Rendered};
use crate::pure::upload::{Entry, EntryMeta, EntryState, Upload, UploadConfig};
use std::any::Any;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use tokio::sync::watch;

/// Where one file's chunks go, as they arrive.  Runs on tokio's blocking
/// pool, so it may do file IO.
pub trait UploadWriter: Send + 'static {
    fn write_chunk(&mut self, data: &[u8]) -> Result<(), Message>;
    /// All of it has arrived: finish it (this may take a while, storing it
    /// elsewhere), returning what consuming the entry gives the view.
    fn finish(self: Box<Self>) -> Result<Box<dyn Any + Send>, Message>;
    /// Cancelled, failed, or the view went: discard what arrived.
    fn abort(self: Box<Self>);
}

/// Makes a writer for each file at preflight, which may refuse it (no room,
/// say): that is the entry's error, before any chunk is sent.
pub trait MakeWriter: Send + Sync + 'static {
    fn make(&self, entry: &EntryMeta) -> Result<Box<dyn UploadWriter>, Message>;
}

/// A file that could not be stored, for this (system's) reason.
pub fn io_problem(e: impl std::fmt::Display) -> Message {
    Message::new("view-upload-io").arg("why", e.to_string())
}

/// The default: each file in a temporary file, deleted when the entry is
/// cancelled or the [`TempUpload`] consumed is dropped.
pub struct TempFiles {
    pub dir: PathBuf,
}

impl Default for TempFiles {
    fn default() -> Self {
        TempFiles { dir: std::env::temp_dir().join(format!("haplak-view-uploads-{}", std::process::id())) }
    }
}

/// A consumed upload's temporary file: deleted when dropped, unless kept.
#[derive(Debug)]
pub struct TempUpload {
    pub path: PathBuf,
    pub meta: EntryMeta,
    keep: bool,
}

impl TempUpload {
    /// Keeps the file (the caller moves or deletes it).
    pub fn keep(mut self) -> PathBuf {
        self.keep = true;
        self.path.clone()
    }
}

impl Drop for TempUpload {
    fn drop(&mut self) {
        if !self.keep {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

struct TempWriter {
    file: std::fs::File,
    path: PathBuf,
    meta: EntryMeta,
}

impl MakeWriter for TempFiles {
    fn make(&self, entry: &EntryMeta) -> Result<Box<dyn UploadWriter>, Message> {
        std::fs::create_dir_all(&self.dir).map_err(io_problem)?;
        let mut id = [0u8; 8];
        getrandom::fill(&mut id).map_err(io_problem)?;
        let path = self.dir.join(id.iter().map(|b| format!("{b:02x}")).collect::<String>());
        let file = std::fs::File::create(&path).map_err(io_problem)?;
        Ok(Box::new(TempWriter { file, path, meta: entry.clone() }))
    }
}

impl UploadWriter for TempWriter {
    fn write_chunk(&mut self, data: &[u8]) -> Result<(), Message> {
        use std::io::Write;
        self.file.write_all(data).map_err(io_problem)
    }

    fn finish(self: Box<Self>) -> Result<Box<dyn Any + Send>, Message> {
        self.file.sync_all().map_err(io_problem)?;
        Ok(Box::new(TempUpload { path: self.path.clone(), meta: self.meta.clone(), keep: false }))
    }

    fn abort(self: Box<Self>) {
        let _ = std::fs::remove_file(&self.path);
    }
}

type Start = dyn Fn(&EntryMeta) -> Result<External, Message> + Send + Sync;

/// Where an upload's files go.
#[derive(Clone)]
pub(crate) enum Goes {
    Here(Arc<dyn MakeWriter>),
    /// From the browser to somewhere else, as each file's `External` says.
    Elsewhere(Arc<Start>),
}

pub(crate) struct Shared {
    pub upload: Upload,
    pub goes: Goes,
    /// What each finished entry's writer gave, until consumed (or how it goes elsewhere, from
    /// when it starts to).
    pub results: HashMap<String, Box<dyn Any + Send>>,
    changed: watch::Sender<u64>,
}

/// An upload's state, shared by the view (to render it) and the socket
/// (which feeds it): see [`crate::LiveContext::allow_upload`].
#[derive(Clone)]
pub struct UploadRef(pub(crate) Arc<Mutex<Shared>>);

impl UploadRef {
    pub(crate) fn new(upload: Upload, goes: Goes) -> Self {
        UploadRef(Arc::new(Mutex::new(Shared { upload, goes, results: HashMap::new(), changed: watch::channel(0).0 })))
    }

    pub(crate) fn lock(&self) -> MutexGuard<'_, Shared> {
        self.0.lock().expect("upload lock")
    }

    /// The files chosen, with their state.
    pub fn entries(&self) -> Vec<Entry> {
        self.lock().upload.entries.clone()
    }

    pub fn name(&self) -> String {
        self.lock().upload.name.clone()
    }

    /// The upload's ref, which is also its file input's id.
    pub fn upload_ref(&self) -> String {
        self.lock().upload.upload_ref.clone()
    }

    pub fn config(&self) -> UploadConfig {
        self.lock().upload.config.clone()
    }

    /// Whether some entry is still arriving or being stored.
    pub fn in_progress(&self) -> bool {
        self.lock().upload.in_progress()
    }

    /// Whether every entry is stored and none failed: a form's button can
    /// wait for this (with `auto_upload`).
    pub fn ready(&self) -> bool {
        let g = self.lock();
        !g.upload.entries.is_empty() && g.upload.entries.iter().all(|e| e.state == EntryState::Stored)
    }

    pub(crate) fn notify(&self) {
        self.lock().changed.send_modify(|n| *n += 1);
    }

    pub(crate) fn subscribe(&self) -> watch::Receiver<u64> {
        self.lock().changed.subscribe()
    }
}

/// `<.live_file_input upload={&@photo}/>`: the file input of an upload,
/// as the LiveView client's `LiveFileUpload` hook expects it.
#[derive(Component)]
pub struct LiveFileInput<'a> {
    pub upload: &'a UploadRef,
}

impl Template for LiveFileInput<'_> {
    fn render(&self, _: &RenderContext) -> Rendered {
        const S: &[&str] = &[
            "<input type=\"file\" id=\"",
            "\" name=\"",
            "\" accept=\"",
            "\" data-phx-hook=\"Phoenix.LiveFileUpload\" data-phx-update=\"ignore\" data-phx-upload-ref=\"",
            "\" data-phx-active-refs=\"",
            "\" data-phx-done-refs=\"",
            "\" data-phx-preflighted-refs=\"",
            "\"",
            "",
            ">",
        ];
        let g = self.upload.lock();
        let u = &g.upload;
        let text = |s: &str| Dynamic::Text(escape(s));
        Rendered::new(
            S,
            vec![
                text(&u.upload_ref),
                text(&u.name),
                text(&u.config.accept.join(",")),
                text(&u.upload_ref),
                text(&u.refs(|_| true)),
                text(&u.refs(|e| e.done())),
                text(&u.refs(|e| e.preflighted)),
                Dynamic::Text(if u.config.auto_upload { " data-phx-auto-upload".into() } else { String::new() }),
                Dynamic::Text(if u.config.max_entries > 1 { " multiple".into() } else { String::new() }),
            ],
        )
    }
}

/// `<.live_img_preview entry={e}/>`: a preview the client draws from the
/// chosen file itself, without sending it.
#[derive(Component)]
pub struct LiveImgPreview<'a> {
    pub entry: &'a Entry,
}

impl Template for LiveImgPreview<'_> {
    fn render(&self, _: &RenderContext) -> Rendered {
        const S: &[&str] = &["<img id=\"phx-preview-", "\" data-phx-upload-ref=\"", "\" data-phx-entry-ref=\"", "\" data-phx-hook=\"Phoenix.LiveImgPreview\" data-phx-update=\"ignore\" alt=\"\">"];
        let e = self.entry;
        Rendered::new(S, vec![Dynamic::Text(escape(&e.meta.entry_ref)), Dynamic::Text(escape(&e.upload_ref)), Dynamic::Text(escape(&e.meta.entry_ref))])
    }
}

/// Told to a view's mailbox when an entry finishes storing (or fails), so
/// the page shows it.
#[derive(Debug, Clone, Copy)]
pub struct UploadChanged;
