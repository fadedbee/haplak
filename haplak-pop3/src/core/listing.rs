/// A message in the maildrop, as the session began.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    /// What tells it from every other message, ever: up to 70 printable ASCII characters.
    pub uid: String,
    /// In octets, as sent (with CRLF line ends).
    pub size: u64,
}

/// The messages of a session, fixed when it began: those added since wait for the next.
#[derive(Clone, Debug, Default)]
pub struct Listing {
    items: Vec<Item>,
    deleted: Vec<bool>,
    /// Those sent whole or in part, which the store may mark as read.
    retrieved: Vec<bool>,
}

/// No such message, or one marked deleted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoSuchMessage;

impl Listing {
    pub fn new(items: Vec<Item>) -> Listing {
        let n = items.len();
        Listing { items, deleted: vec![false; n], retrieved: vec![false; n] }
    }

    /// Message `n` (from one), unless it has been marked deleted.
    pub fn get(&self, n: u32) -> Result<&Item, NoSuchMessage> {
        let i = (n as usize).checked_sub(1).ok_or(NoSuchMessage)?;
        match self.items.get(i) {
            Some(item) if !self.deleted[i] => Ok(item),
            _ => Err(NoSuchMessage),
        }
    }

    /// How many messages are left, and their octets (STAT).
    pub fn stat(&self) -> (usize, u64) {
        self.live().fold((0, 0), |(n, size), (_, item)| (n + 1, size + item.size))
    }

    /// The messages not marked deleted, with their numbers.
    pub fn live(&self) -> impl Iterator<Item = (u32, &Item)> {
        self.items.iter().enumerate().filter(|(i, _)| !self.deleted[*i]).map(|(i, item)| (i as u32 + 1, item))
    }

    pub fn delete(&mut self, n: u32) -> Result<(), NoSuchMessage> {
        self.get(n)?;
        self.deleted[n as usize - 1] = true;
        Ok(())
    }

    pub fn retrieved(&mut self, n: u32) {
        if let Some(r) = self.retrieved.get_mut((n as usize).wrapping_sub(1)) {
            *r = true;
        }
    }

    /// RSET: nothing is deleted after all.
    pub fn reset(&mut self) {
        self.deleted.iter_mut().for_each(|d| *d = false);
    }

    /// The UIDs of the messages marked deleted, to delete at QUIT.
    pub fn to_delete(&self) -> Vec<String> {
        self.items.iter().zip(&self.deleted).filter(|(_, d)| **d).map(|(i, _)| i.uid.clone()).collect()
    }

    /// The UIDs of the messages sent and not deleted.
    pub fn to_mark_read(&self) -> Vec<String> {
        self.items.iter().enumerate().filter(|(i, _)| self.retrieved[*i] && !self.deleted[*i]).map(|(_, item)| item.uid.clone()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(uid: &str, size: u64) -> Item {
        Item { uid: uid.into(), size }
    }

    #[test]
    fn deleted_messages_keep_their_numbers_until_quit() {
        let mut l = Listing::new(vec![item("a", 10), item("b", 20), item("c", 30)]);
        assert_eq!(l.stat(), (3, 60));
        l.delete(2).unwrap();
        assert_eq!(l.delete(2), Err(NoSuchMessage));
        assert_eq!(l.get(2), Err(NoSuchMessage));
        assert_eq!(l.get(0), Err(NoSuchMessage));
        assert_eq!(l.get(4), Err(NoSuchMessage));
        assert_eq!(l.get(3).unwrap().uid, "c");
        assert_eq!(l.stat(), (2, 40));
        assert_eq!(l.live().map(|(n, _)| n).collect::<Vec<_>>(), [1, 3]);
        l.retrieved(1);
        l.retrieved(2);
        assert_eq!((l.to_delete(), l.to_mark_read()), (vec!["b".to_string()], vec!["a".to_string()]));
        l.reset();
        assert_eq!(l.stat(), (3, 60));
        assert!(l.to_delete().is_empty());
    }
}
