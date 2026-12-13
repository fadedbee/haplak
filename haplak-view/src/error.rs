//! Reporting errors: a panic in an HTTP handler, a first render or a live
//! view is caught, the visitor shown an error page (or the view reloaded),
//! and a [`Report`] given to the app's [`ErrorReporter`].

pub use crate::core::error::{Panic, Report};

/// Where reports go.  The default is [`JournalReporter`]: standard error,
/// which systemd keeps in the journal.
pub trait ErrorReporter: Send + Sync {
    fn report(&self, report: &Report);
}

/// A shared reporter (one an app keeps in its state, say).
impl<T: ErrorReporter + ?Sized> ErrorReporter for std::sync::Arc<T> {
    fn report(&self, report: &Report) {
        (**self).report(report);
    }
}

/// Writes each report to standard error, every line starting with `tag`
/// (the app and node, say).
pub struct JournalReporter {
    tag: String,
}

impl JournalReporter {
    pub fn new(tag: impl Into<String>) -> JournalReporter {
        JournalReporter { tag: tag.into() }
    }
}

impl Default for JournalReporter {
    fn default() -> JournalReporter {
        JournalReporter::new("haplak-view")
    }
}

impl ErrorReporter for JournalReporter {
    fn report(&self, report: &Report) {
        eprintln!("{}", report.journal(&self.tag));
    }
}

/// Keeps reports, for tests.
#[derive(Clone, Default)]
pub struct MemoryReporter(pub std::sync::Arc<std::sync::Mutex<Vec<Report>>>);

impl MemoryReporter {
    pub fn reports(&self) -> Vec<Report> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

impl ErrorReporter for MemoryReporter {
    fn report(&self, report: &Report) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).push(report.clone());
    }
}
