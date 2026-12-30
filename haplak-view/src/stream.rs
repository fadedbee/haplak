//! Streams: lists that the browser keeps and the server forgets, so that a page can show
//! thousands of entries, or one that grows all day, at the cost of only those it's sending.

use crate::pure::rendered::{Opaque, StreamInsert, StreamPart};
use crate::pure::stream::Pending;
use std::sync::{Arc, Mutex, MutexGuard};

/// A list of `T` in the browser. The page holds one in a field, and says what to add, change or
/// remove:
///
/// ```ignore
/// struct Orders { recent: Stream<Order> }
///
/// // In mount: each entry's element has the id `orders-<its key>`.
/// let mut recent = Stream::new("orders", |o: &Order| o.id).keep_first(100);
/// recent.extend(latest);
/// // As each new one arrives:
/// self.recent.push_front(order);
/// ```
///
/// Its template gives the container an `id` and `phx-update="stream"`, and each entry's
/// element the id that comes with it:
///
/// ```html
/// <ul id="orders" phx-update="stream">
///   <li :for={(id, order) <- @recent} id={id}>{&order.name}</li>
/// </ul>
/// ```
///
/// The entries are dropped once sent, so the server can't list them, and an entry is changed by
/// inserting it again, whole. If the container leaves the page and comes back, so must they
/// (hide it, instead).
pub struct Stream<T> {
    name: &'static str,
    key: Box<dyn Fn(&T) -> String + Send + Sync>,
    limit: Option<i64>,
    pending: Arc<Mutex<Pending<Arc<T>>>>,
}

/// What the server calls once a stream's changes have been sent.
pub(crate) struct Sent(Box<dyn Fn() + Send + Sync>);

impl Sent {
    pub fn tell(sent: &Opaque) {
        if let Some(s) = sent.0.downcast_ref::<Sent>() {
            (s.0)();
        }
    }
}

impl<T: Send + Sync + 'static> Stream<T> {
    /// An empty stream, whose name no other on the page has. `key` gives what identifies an
    /// entry: two with the same key are the same entry.
    pub fn new<K: ToString>(name: &'static str, key: impl Fn(&T) -> K + Send + Sync + 'static) -> Self {
        Stream { name, key: Box::new(move |t| key(t).to_string()), limit: None, pending: Arc::default() }
    }

    /// Has the browser keep only the first `n` entries, as more are put before them. (An entry
    /// put after `n` others goes at once.)
    pub fn keep_first(mut self, n: usize) -> Self {
        self.limit = i64::try_from(n).ok();
        self
    }

    /// Has the browser keep only the last `n` entries, as more are put after them.
    pub fn keep_last(mut self, n: usize) -> Self {
        self.limit = i64::try_from(n).ok().map(|n| -n);
        self
    }

    fn lock(&self) -> MutexGuard<'_, Pending<Arc<T>>> {
        self.pending.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn id(&self, key: &str) -> String {
        format!("{}-{key}", self.name)
    }

    fn put(&mut self, entry: T, at: i64) {
        let insert = StreamInsert { id: self.id(&(self.key)(&entry)), at, limit: self.limit };
        self.lock().insert(insert, Arc::new(entry));
    }

    /// Adds an entry at the end, or changes it where it is.
    pub fn push(&mut self, entry: T) {
        self.put(entry, -1);
    }

    /// Adds an entry at the start, or changes it where it is.
    pub fn push_front(&mut self, entry: T) {
        self.put(entry, 0);
    }

    /// Adds an entry before the one that is `at` (counted from 0), or changes it where it is.
    pub fn insert(&mut self, at: usize, entry: T) {
        self.put(entry, i64::try_from(at).unwrap_or(-1));
    }

    /// Adds entries at the end, or changes those already there.
    pub fn extend(&mut self, entries: impl IntoIterator<Item = T>) {
        entries.into_iter().for_each(|e| self.push(e));
    }

    /// Takes away the entry with this key, if it's there.
    pub fn remove(&mut self, key: impl ToString) {
        let id = self.id(&key.to_string());
        self.lock().remove(id);
    }

    /// Takes every entry away (for a new search, say).
    pub fn clear(&mut self) {
        self.lock().reset();
    }

    /// The new entries, each with its element's id (what a template's `:for` goes through).
    #[doc(hidden)]
    pub fn entries(&self) -> Vec<(String, Arc<T>)> {
        self.lock().inserts().map(|(i, t)| (i.id.clone(), t.clone())).collect()
    }

    /// What the render of its container says of it.
    #[doc(hidden)]
    pub fn part(&self) -> StreamPart {
        let p = self.lock();
        let pending = self.pending.clone();
        let sent = Sent(Box::new(move || *pending.lock().unwrap_or_else(|e| e.into_inner()) = Pending::default()));
        StreamPart { name: self.name.into(), inserts: p.inserts().map(|(i, _)| i.clone()).collect(), deletes: p.deletes().to_vec(), reset: p.is_reset(), sent: Opaque(Arc::new(sent)) }
    }
}
