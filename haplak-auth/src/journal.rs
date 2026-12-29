//! What the node's journal is told about logging in: at most once a minute for each kind of
//! thing, as whoever is guessing at passwords decides how often it happens. It names users by
//! their ids, and never a network or what was typed.

use crate::auth::Auth;
use crate::pure::lockout::Account;
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const AT_MOST_EVERY: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Event {
    NetworkLockedOut,
    /// This account is being guessed at from many networks.
    AccountGuessedAt(Account),
    /// Too many passwords are waiting to be checked.
    TooBusy,
    /// A link was wanted, and nobody has said what the site's address is.
    NoBaseUrl,
}

#[derive(Default)]
pub(crate) struct Journal(Mutex<HashMap<std::mem::Discriminant<Event>, Instant>>);

impl Journal {
    /// Whether an event of this kind is due to be told, which counts as telling it.
    fn due(&self, event: Event, now: Instant) -> bool {
        let mut told = self.0.lock().unwrap();
        let kind = std::mem::discriminant(&event);
        let due = told.get(&kind).is_none_or(|at| now.duration_since(*at) >= AT_MOST_EVERY);
        if due {
            told.insert(kind, now);
        }
        due
    }
}

impl Auth {
    pub(crate) fn tell(&self, event: Event) {
        if !self.journal.due(event, Instant::now()) {
            return;
        }
        let id = self.db.node().id();
        match event {
            Event::NetworkLockedOut => eprintln!("n{id}: a network is locked out of logging in, after {} failed logins", self.config.lockout_failures),
            Event::AccountGuessedAt(account) => {
                let whom = match account {
                    Account::User(user) => format!("user {user}"),
                    Account::Nobody(_) => "a name that nobody has".into(),
                };
                eprintln!("n{id}: {whom} is being guessed at from many networks: from those that haven't logged in to it before, one login a minute is looked at");
            }
            Event::TooBusy => eprintln!("n{id}: too many passwords to check at once: some logins were told to try again"),
            Event::NoBaseUrl => eprintln!("n{id}: a link wasn't made, as the site's address isn't known: set base_url in the config"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_kind_is_told_once_a_minute() {
        let (j, start) = (Journal::default(), Instant::now());
        assert!(j.due(Event::NetworkLockedOut, start));
        assert!(!j.due(Event::NetworkLockedOut, start + Duration::from_secs(59)));
        assert!(j.due(Event::AccountGuessedAt(Account::User(1)), start));
        assert!(!j.due(Event::AccountGuessedAt(Account::User(2)), start), "whoever it is");
        assert!(j.due(Event::NetworkLockedOut, start + Duration::from_secs(60)));
    }
}
