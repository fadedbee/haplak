//! Keeping to limits on connections, and saying so.

use crate::pure::network::{Full, Network, Open, TcpLimits};
use std::collections::HashMap;
use std::hash::Hash;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// A connection counted for as long as this lives, so that one whose task panics is uncounted
/// too.
#[derive(Debug)]
pub struct Counted {
    open: Arc<Mutex<Open>>,
    net: Network,
}

impl Counted {
    /// Counts a connection from `net` among those `open`, if `limits` allow it.
    pub fn enter(open: &Arc<Mutex<Open>>, net: Network, limits: &TcpLimits) -> Result<Counted, Full> {
        open.lock().unwrap_or_else(PoisonError::into_inner).enter(net, limits)?;
        Ok(Counted { open: open.clone(), net })
    }
}

impl Drop for Counted {
    fn drop(&mut self) {
        self.open.lock().unwrap_or_else(PoisonError::into_inner).leave(self.net);
    }
}

/// What the journal is told at most once a minute for each kind `K`: that a limit was reached,
/// say, as whoever reaches it decides how often it happens.
#[derive(Debug)]
pub struct Seldom<K>(Mutex<HashMap<K, Instant>>);

impl<K> Default for Seldom<K> {
    fn default() -> Seldom<K> {
        Seldom(Mutex::default())
    }
}

impl<K: Eq + Hash> Seldom<K> {
    const EVERY: Duration = Duration::from_secs(60);

    /// Runs `tell`, unless it did for `kind` in the last minute.
    pub fn tell(&self, kind: K, tell: impl FnOnce()) {
        if self.due(kind, Instant::now()) {
            tell();
        }
    }

    fn due(&self, kind: K, now: Instant) -> bool {
        let mut told = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let due = told.get(&kind).is_none_or(|at| now.duration_since(*at) >= Self::EVERY);
        if due {
            told.insert(kind, now);
        }
        due
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_connection_is_counted_while_it_lives() {
        let (open, net) = (Arc::default(), Network::of([192, 0, 2, 1].into()));
        let limits = TcpLimits { total: 1, per_network: 1 };
        let one = Counted::enter(&open, net, &limits).unwrap();
        assert_eq!(Counted::enter(&open, net, &limits).unwrap_err(), Full::InAll);
        drop(one);
        assert!(Counted::enter(&open, net, &limits).is_ok());
    }

    #[test]
    fn each_kind_is_told_once_a_minute() {
        let (seldom, start) = (Seldom::default(), Instant::now());
        assert!(seldom.due("a", start) && seldom.due("b", start));
        assert!(!seldom.due("a", start + Duration::from_secs(59)));
        assert!(seldom.due("a", start + Duration::from_secs(60)));
    }
}
