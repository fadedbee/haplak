//! Whose turn it is: how many requests, or uploads, each account has going on at once.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// The turns of every account that has any.
pub(crate) struct Turns {
    each: usize,
    /// How long to wait for one: two mail apps of one person's may ask a little too much.
    wait: Duration,
    accounts: Mutex<HashMap<String, Arc<Semaphore>>>,
}

/// One turn, which ends when this is dropped.
pub(crate) struct Turn {
    turns: Arc<Turns>,
    account: String,
    permit: Option<OwnedSemaphorePermit>,
}

impl Turns {
    pub(crate) fn new(each: u32, wait: Duration) -> Arc<Turns> {
        Arc::new(Turns { each: each as usize, wait, accounts: Mutex::default() })
    }

    /// A turn for `account`, or `None` if it has as many as it may, and none has ended in time.
    pub(crate) async fn take(self: &Arc<Turns>, account: &str) -> Option<Turn> {
        let semaphore = self.accounts.lock().unwrap_or_else(PoisonError::into_inner).entry(account.to_string()).or_insert_with(|| Arc::new(Semaphore::new(self.each))).clone();
        // Made first, so that the account is forgotten if this is given up, or cancelled.
        let mut turn = Turn { turns: self.clone(), account: account.to_string(), permit: None };
        turn.permit = Some(tokio::time::timeout(self.wait, semaphore.acquire_owned()).await.ok()?.ok()?);
        Some(turn)
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        let mut accounts = self.turns.accounts.lock().unwrap_or_else(PoisonError::into_inner);
        drop(self.permit.take());
        // Only the table has it: nobody is waiting, and every turn has ended.
        if accounts.get(&self.account).is_some_and(|s| Arc::strong_count(s) == 1) {
            accounts.remove(&self.account);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn each_account_has_its_turns() {
        let turns = Turns::new(2, Duration::from_millis(20));
        let (a, b) = (turns.take("ann").await, turns.take("ann").await);
        assert!(a.is_some() && b.is_some());
        assert!(turns.take("ann").await.is_none());
        assert!(turns.take("bob").await.is_some(), "another account's are its own");
        drop(a);
        assert!(turns.take("ann").await.is_some());
        drop(b);
        assert!(turns.accounts.lock().unwrap().is_empty(), "an account with none is forgotten");
    }

    #[tokio::test]
    async fn one_who_waits_gets_the_next() {
        let turns = Turns::new(1, Duration::from_secs(10));
        let first = turns.take("ann").await;
        let (second, ()) = tokio::join!(turns.take("ann"), async { drop(first) });
        assert!(second.is_some());
    }
}
