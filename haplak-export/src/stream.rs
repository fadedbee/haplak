//! The live stream: every change from a slot on, as it is applied.
//!
//! It reads the decided log as change files do (haplak-consensus's subscription, each slot once the
//! applier has applied it, skipping what didn't commit), so a stream and a change file of the
//! same slots always agree, and a stream can start at any slot the log still holds. A slow
//! reader never holds the database up: the subscription is only a position in the log.
//!
//! Each slot is one item, ready to apply: in SQL it is its own transaction, ending by
//! recording the slot reached; in JSON it is change lines. A stream ends at a change of shape.

use crate::export::{rfc3339, ChangeRun};
use crate::source::{Items, LogFrom, Source};
use crate::{Error, ExportOptions, Stop};
use haplak_db::Database;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;

/// Items a stream may have ready before its reader takes them.
const CAPACITY: usize = 64;

/// What a stream yields.
#[derive(Clone, Debug, PartialEq)]
pub enum StreamItem {
    /// First: what a consumer applies before the slots (JSON: a header line; SQL: session
    /// settings).
    Start(String),
    /// One slot's changes (only slots that change an exported model).
    Slot { slot: u64, time: u64, text: String },
    /// An exported model changed shape: the copy needs a fresh snapshot. The stream ends.
    SchemaChanged(Stop),
    /// The stream failed, and ends.
    Failed(String),
}

/// A running stream: read it as an iterator (blocking), or with [`next_async`](Self::next_async)
/// from async code. Dropping it stops the stream.
pub struct ExportStream {
    rx: tokio::sync::mpsc::Receiver<StreamItem>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl ExportStream {
    /// The next item, from async code.
    pub async fn next_async(&mut self) -> Option<StreamItem> {
        self.rx.recv().await
    }
}

impl Iterator for ExportStream {
    type Item = StreamItem;

    /// The next item, waiting for it (don't call this from async code: use
    /// [`next_async`](ExportStream::next_async)).
    fn next(&mut self) -> Option<StreamItem> {
        self.rx.blocking_recv()
    }
}

impl Drop for ExportStream {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.rx.close();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

pub(crate) fn start(db: Arc<Database>, from: u64, opts: ExportOptions) -> Result<ExportStream, Error> {
    let (tx, rx) = tokio::sync::mpsc::channel(CAPACITY);
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), Error>>();
    let stop = Arc::new(AtomicBool::new(false));
    let stopping = stop.clone();
    let thread = std::thread::Builder::new().name("haplak-export stream".into()).spawn(move || {
        let db = &*db;
        // Set up: what the copy holds at `from`, checked against the slots applied so far.
        let setup = (|| -> Result<(ChangeRun<'_>, String), Error> {
            let source = Source::online(db)?;
            let applied = source.next_slot();
            if from > applied {
                return Err(Error::Refused(format!("slot {from} hasn't been applied here yet (every slot below {applied} has)")));
            }
            let prescan = LogFrom::Online(db, None);
            let run = ChangeRun::new(db.models(), &source, &prescan, from, Some(applied), &opts, true)?;
            Ok((run, start_text(&opts, &source, from)))
        })();
        let (mut run, start) = match setup {
            Ok(s) => {
                let _ = ready_tx.send(Ok(()));
                s
            }
            Err(e) => {
                let _ = ready_tx.send(Err(e));
                return;
            }
        };
        if tx.blocking_send(StreamItem::Start(start)).is_err() {
            return;
        }
        let mut items = Items::online(db);
        let log = LogFrom::Online(db, Some(stopping.clone()));
        let r = log.each(from, None, &mut |ev| {
            if stopping.load(Ordering::Relaxed) {
                return Ok(false);
            }
            let text = run.slot(&ev, &mut items)?;
            if text.is_empty() {
                return Ok(true);
            }
            Ok(tx.blocking_send(StreamItem::Slot { slot: ev.slot, time: ev.time, text }).is_ok())
        });
        let last = match r {
            Ok(()) => return,
            Err(Error::SchemaChanged(s)) => StreamItem::SchemaChanged(s),
            Err(e) => StreamItem::Failed(e.to_string()),
        };
        let _ = tx.blocking_send(last);
    })?;
    match ready_rx.recv() {
        Ok(Ok(())) => Ok(ExportStream { rx, stop, thread: Some(thread) }),
        Ok(Err(e)) => {
            let _ = thread.join();
            Err(e)
        }
        Err(_) => Err(Error::Refused("the stream's thread stopped".into())),
    }
}

/// What a consumer applies first.
fn start_text(opts: &ExportOptions, source: &Source, from: u64) -> String {
    #[cfg(any(feature = "mariadb", feature = "postgres"))]
    {
        use crate::core::sql::Dialect;
        let d = match opts.format {
            #[cfg(feature = "mariadb")]
            crate::Format::Mariadb => Some(Dialect::MariaDb),
            #[cfg(feature = "postgres")]
            crate::Format::Postgres => Some(Dialect::Postgres),
            #[allow(unreachable_patterns)]
            _ => None,
        };
        if let Some(d) = d {
            return format!("-- haplak-db export ({}): a live stream of cluster {:?}'s changes from slot {from}.\n{}", d.name(), source.cluster, d.preamble()) + crate::core::sql::changes_start(d);
        }
    }
    let _ = (opts, from);
    let header = serde_json::json!({
        "haplak_export": crate::core::jsonl::FORMAT,
        "kind": "stream",
        "cluster": source.cluster,
        "since": from,
        "time": rfc3339(source.snap.last_time().unwrap_or(0)),
    });
    format!("{header}\n")
}
