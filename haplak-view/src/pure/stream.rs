//! What a stream has yet to send.

use super::rendered::StreamInsert;

/// A stream's changes since it was last sent, in the order they were made.
#[derive(Debug, Clone)]
pub struct Pending<T> {
    inserts: Vec<(StreamInsert, T)>,
    deletes: Vec<String>,
    reset: bool,
}

impl<T> Default for Pending<T> {
    fn default() -> Self {
        Pending { inserts: Vec::new(), deletes: Vec::new(), reset: false }
    }
}

impl<T> Pending<T> {
    /// The entry whose element is `insert.id`, new or changed. One not yet sent is replaced.
    pub fn insert(&mut self, insert: StreamInsert, entry: T) {
        match self.inserts.iter_mut().find(|(i, _)| i.id == insert.id) {
            Some((_, old)) => *old = entry,
            None => self.inserts.push((insert, entry)),
        }
    }

    pub fn remove(&mut self, id: String) {
        self.inserts.retain(|(i, _)| i.id != id);
        // (It may be in the browser too, from before.)
        if !self.deletes.contains(&id) {
            self.deletes.push(id);
        }
    }

    /// Takes every element away, and forgets what was to be done to them.
    pub fn reset(&mut self) {
        *self = Pending { reset: true, ..Pending::default() };
    }

    pub fn inserts(&self) -> impl Iterator<Item = &(StreamInsert, T)> {
        self.inserts.iter()
    }

    pub fn deletes(&self) -> &[String] {
        &self.deletes
    }

    pub fn is_reset(&self) -> bool {
        self.reset
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_sent_is_the_least_that_gives_the_same_list() {
        let at = |id: &str| StreamInsert { id: id.into(), at: -1, limit: None };
        let mut p = Pending::default();
        p.insert(at("a"), 1);
        p.insert(at("b"), 2);
        p.insert(at("a"), 3);
        assert_eq!(p.inserts().map(|(i, n)| (i.id.as_str(), *n)).collect::<Vec<_>>(), [("a", 3), ("b", 2)]);
        p.remove("a".into());
        assert_eq!((p.inserts().count(), p.deletes()), (1, &["a".to_string()][..]));
        p.reset();
        assert_eq!((p.inserts().count(), p.deletes().len(), p.is_reset()), (0, 0, true));
    }
}
