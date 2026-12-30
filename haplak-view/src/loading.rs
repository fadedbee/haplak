//! Loading what takes a while without holding the page up: [`AsyncResult`], and
//! [`LiveContext::load`] and [`LiveContext::start_async`], which run it beside the page.

use crate::error::{ErrorReporter, Report};
use crate::live_view::{LiveContext, Mailbox};
use crate::panic::catching;
use haplak_message::Message;
use std::any::Any;
use std::future::Future;
use std::sync::{Arc, OnceLock};
use tokio::task::AbortHandle;

/// Something being loaded beside the page, by [`LiveContext::load`]: the page shows at once, and
/// again when this has loaded.
///
/// ```html
/// <.async_result value={&@report} :let={report}>
///   <:loading>{t("app-checking")}</:loading>
///   {report.summary()}
/// </.async_result>
/// ```
///
/// Dropping it (by putting another in its place, say) stops the loading.
pub struct AsyncResult<T> {
    found: Arc<OnceLock<Result<T, Message>>>,
    task: Option<AbortHandle>,
}

impl<T> AsyncResult<T> {
    /// One that has already loaded.
    pub fn ready(value: T) -> Self {
        AsyncResult { found: Arc::new(OnceLock::from(Ok(value))), task: None }
    }

    /// One that couldn't be loaded.
    pub fn failed(why: Message) -> Self {
        AsyncResult { found: Arc::new(OnceLock::from(Err(why))), task: None }
    }

    pub fn is_loading(&self) -> bool {
        self.found.get().is_none()
    }

    /// What was loaded, once it has been.
    pub fn ok(&self) -> Option<&T> {
        self.found.get()?.as_ref().ok()
    }

    /// What was loaded, to change.
    pub fn ok_mut(&mut self) -> Option<&mut T> {
        Arc::get_mut(&mut self.found)?.get_mut()?.as_mut().ok()
    }

    /// Why it couldn't be loaded, if it couldn't.
    pub fn error(&self) -> Option<&Message> {
        self.found.get()?.as_ref().err()
    }
}

impl<T> Drop for AsyncResult<T> {
    fn drop(&mut self) {
        if let Some(t) = &self.task {
            t.abort();
        }
    }
}

/// What a [`start_async`](LiveContext::start_async) came to, in `handle_info`.
#[derive(Debug, Clone, PartialEq)]
pub struct AsyncDone<T> {
    pub name: &'static str,
    /// An `Err` if it panicked (which has been reported): a message to show.
    pub result: Result<T, Message>,
}

/// A letter that only has the page render again: something it shows has loaded.
pub(crate) struct Loaded;

/// A letter from [`LiveContext::start_async`], good only while its task is the last of its name.
pub(crate) struct TaskLetter {
    pub name: &'static str,
    pub number: u64,
    pub message: Box<dyn Any + Send>,
}

/// The tasks started by name, by which part of the page (a component's number, if one's).
#[derive(Default)]
pub(crate) struct Tasks {
    last: u64,
    running: Vec<Task>,
}

struct Task {
    at: Option<u64>,
    name: &'static str,
    number: u64,
    handle: AbortHandle,
}

impl Tasks {
    /// Whether this is what the last task of that name came to, which it's then forgotten for.
    pub fn finished(&mut self, at: Option<u64>, letter: &TaskLetter) -> bool {
        let n = self.running.len();
        self.running.retain(|t| (t.at, t.name, t.number) != (at, letter.name, letter.number));
        self.running.len() < n
    }

    fn stop(&mut self, which: impl Fn(Option<u64>, &'static str) -> bool) {
        self.running.retain(|t| {
            let stop = which(t.at, t.name);
            if stop {
                t.handle.abort();
            }
            !stop
        });
    }

    /// The component of that number has gone.
    pub fn component_gone(&mut self, number: u64) {
        self.stop(|at, _| at == Some(number));
    }
}

/// Runs `work` until it's done or the page has gone: what it gave, unless it panicked.
async fn run<T>(work: impl Future<Output = T>, mut mailbox: Mailbox, reporter: Option<Arc<dyn ErrorReporter>>, path: String) -> Option<Result<T, Message>> {
    tokio::select! {
        done = catching(work) => Some(done.map_err(|panic| {
            if let Some(r) = reporter {
                r.report(&Report { panic, path: Some(path), route: None, user: None });
            }
            Message::new("view-load-failed")
        })),
        () = mailbox.gone() => None,
    }
}

impl<S> LiveContext<S> {
    fn path(&self) -> String {
        self.url.split('?').next().unwrap_or("").to_string()
    }

    /// Runs `work` beside the page, which shows at once with this still loading, and again when
    /// it's done. An `Err` is a message to show; a panic is reported, and shown as one. It's
    /// stopped if the page goes. Before the page is connected nothing runs (its first render
    /// shows this loading), as it's mounted again a moment later.
    ///
    /// ```ignore
    /// async fn mount(ctx: &mut LiveContext<App>, _: &Params) -> Result<Self, Refusal> {
    ///     let dns = ctx.state().dns.clone();
    ///     Ok(DomainPage { records: ctx.load(async move { Ok(dns.records().await) }) })
    /// }
    /// ```
    pub fn load<T: Send + Sync + 'static>(&self, work: impl Future<Output = Result<T, Message>> + Send + 'static) -> AsyncResult<T> {
        let found = Arc::new(OnceLock::new());
        let Some(mailbox) = self.mailbox() else { return AsyncResult { found, task: None } };
        let (slot, reporter, path) = (found.clone(), self.reporter.clone(), self.path());
        let task = tokio::spawn(async move {
            if let Some(done) = run(work, mailbox.clone(), reporter, path).await {
                let _ = slot.set(done.and_then(|r| r));
                // Before the page is told, so that it alone holds what was loaded.
                drop(slot);
                let _ = mailbox.send(Loaded);
            }
        });
        AsyncResult { found, task: Some(task.abort_handle()) }
    }

    /// Runs `work` beside the page, which hears what it came to in `handle_info`, as an
    /// [`AsyncDone<T>`](AsyncDone). Another started with the same name takes its place. It's
    /// stopped if the page goes, and a panic is reported. Nothing runs before the page is
    /// connected. To only show what was loaded, [`load`](Self::load) is simpler.
    ///
    /// ```ignore
    /// ctx.start_async("invoice", make_invoice(order));
    /// // In handle_info:
    /// if let Ok(done) = message.downcast::<AsyncDone<Invoice>>() { .. }
    /// ```
    pub fn start_async<T: Send + 'static>(&mut self, name: &'static str, work: impl Future<Output = T> + Send + 'static) {
        self.cancel_async(name);
        let Some(mailbox) = self.mailbox() else { return };
        self.tasks.last += 1;
        let (number, reporter, path) = (self.tasks.last, self.reporter.clone(), self.path());
        let task = tokio::spawn(async move {
            if let Some(result) = run(work, mailbox.clone(), reporter, path).await {
                let _ = mailbox.send(TaskLetter { name, number, message: Box::new(AsyncDone { name, result }) });
            }
        });
        self.tasks.running.push(Task { at: self.at, name, number, handle: task.abort_handle() });
    }

    /// Stops what [`start_async`](Self::start_async) started with this name: the page won't hear
    /// of it.
    pub fn cancel_async(&mut self, name: &'static str) {
        let here = self.at;
        self.tasks.stop(|at, n| at == here && n == name);
    }
}
