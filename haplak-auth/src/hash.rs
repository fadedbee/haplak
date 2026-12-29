//! Passwords: argon2id, each hash with its own random salt. Each takes about 19 MB and one
//! processor for tens of milliseconds, by design, so [`Hasher`] limits how many are worked out
//! at once.

use crate::pure::checks::PASSWORD_MAX;
use argon2::Argon2;
use argon2::password_hash::phc::PasswordHash;
use argon2::password_hash::{PasswordHasher, PasswordVerifier};
use haplak_db::Error;
use std::sync::{Arc, LazyLock};
use std::time::Duration;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// How long a login waits for its turn, before it's told to try again.
const TURN: Duration = Duration::from_secs(5);

/// An argon2id PHC string for `password`, with a fresh random salt.
pub fn hash_password(password: &str) -> Result<String, String> {
    Argon2::default().hash_password(password.as_bytes()).map(|h| h.to_string()).map_err(|e| format!("hashing the password: {e}"))
}

/// Whether `password` matches the PHC string `hash`.
pub fn verify_password(password: &str, hash: &str) -> bool {
    match PasswordHash::new(hash) {
        Ok(parsed) => Argon2::default().verify_password(password.as_bytes(), &parsed).is_ok(),
        Err(_) => false,
    }
}

/// As [`verify_password`], but as slow when there is no password to match (`None`, or a hash
/// that isn't one), so that how long it takes doesn't say whether there is such a user.
fn verify_slowly(password: &str, hash: Option<&str>) -> bool {
    static NOBODYS: LazyLock<String> = LazyLock::new(|| hash_password("nobody's").unwrap_or_default());
    match hash.filter(|h| PasswordHash::new(h).is_ok()) {
        Some(hash) => verify_password(password, hash),
        None => {
            verify_password(password, &NOBODYS);
            false
        }
    }
}

/// How checking a password went.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Checked {
    Right,
    Wrong,
    /// Not looked at: the caller's `admit` said no.
    Refused,
}

/// Hashes passwords away from the async threads, no more of them at once than there are
/// processors: more would take no less time, and could use up the node's memory.
pub(crate) struct Hasher {
    turns: Arc<Semaphore>,
    wait: Duration,
}

impl Hasher {
    pub(crate) fn new() -> Hasher {
        Hasher::with(std::thread::available_parallelism().map_or(1, usize::from), TURN)
    }

    fn with(at_once: usize, wait: Duration) -> Hasher {
        Hasher { turns: Arc::new(Semaphore::new(at_once)), wait }
    }

    /// Waits for a turn. An error: there were too many waiting.
    async fn turn(&self) -> Result<OwnedSemaphorePermit, Error> {
        match tokio::time::timeout(self.wait, self.turns.clone().acquire_owned()).await {
            Ok(Ok(turn)) => Ok(turn),
            _ => Err(haplak_db::refused("auth-unavailable")),
        }
    }

    /// Does `work` off the async threads. The turn ends with the work, even if whoever asked for
    /// it has gone.
    async fn run<T: Send + 'static>(turn: OwnedSemaphorePermit, work: impl FnOnce() -> T + Send + 'static) -> Result<T, Error> {
        let done = tokio::task::spawn_blocking(move || {
            let _turn = turn;
            work()
        });
        done.await.map_err(|e| Error::Stopped(e.to_string()))
    }

    /// An argon2id hash of `password`.
    pub(crate) async fn hash(&self, password: &str) -> Result<String, Error> {
        let (turn, password) = (self.turn().await?, password.to_string());
        Self::run(turn, move || hash_password(&password)).await?.map_err(Error::Encode)
    }

    /// Whether `password` matches `hash` (`None`: there is no such user). `admit` is asked once
    /// it is this one's turn, just before it is looked at, so that however many are waiting, it
    /// decides on each knowing how the others went.
    pub(crate) async fn check(&self, password: &str, hash: Option<&str>, admit: impl FnOnce() -> bool) -> Result<Checked, Error> {
        // Nobody has one this long, so there's nothing to work out.
        if password.chars().nth(PASSWORD_MAX).is_some() {
            return Ok(if admit() { Checked::Wrong } else { Checked::Refused });
        }
        let turn = self.turn().await?;
        if !admit() {
            return Ok(Checked::Refused);
        }
        let (password, hash) = (password.to_string(), hash.map(str::to_string));
        let right = Self::run(turn, move || verify_slowly(&password, hash.as_deref())).await?;
        Ok(if right { Checked::Right } else { Checked::Wrong })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Instant;

    #[test]
    fn passwords_hash_with_their_own_salt_and_verify() {
        let a = hash_password("correct horse").unwrap();
        let b = hash_password("correct horse").unwrap();
        assert!(a.starts_with("$argon2id$"), "{a}");
        assert_ne!(a, b, "each hash has its own salt");
        assert!(verify_password("correct horse", &a));
        assert!(!verify_password("wrong horse", &a));
        assert!(!verify_password("correct horse", "not a hash"));
        assert!(verify_slowly("correct horse", Some(&a)) && !verify_slowly("wrong horse", Some(&a)));
        assert!(!verify_slowly("nobody's", None) && !verify_slowly("nobody's", Some("none:1f")));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn only_so_many_are_worked_out_at_once() {
        let hasher = Arc::new(Hasher::with(3, Duration::from_secs(60)));
        let (running, most) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let all: Vec<_> = (0..100)
            .map(|_| {
                let (hasher, running, most) = (hasher.clone(), running.clone(), most.clone());
                tokio::spawn(async move {
                    let turn = hasher.turn().await.unwrap();
                    let work = move || {
                        most.fetch_max(running.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                        std::thread::sleep(Duration::from_millis(5));
                        running.fetch_sub(1, Ordering::SeqCst);
                    };
                    Hasher::run(turn, work).await.unwrap();
                })
            })
            .collect();
        for one in all {
            one.await.unwrap();
        }
        assert_eq!(most.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn whoever_waits_too_long_is_told_to_try_again() {
        let hasher = Hasher::with(1, Duration::from_millis(50));
        let hash = hash_password("correct horse").unwrap();
        let busy = hasher.turn().await.unwrap();
        let mut asked = false;
        let waited = hasher.check("correct horse", Some(&hash), || {
            asked = true;
            true
        });
        assert_eq!(waited.await, Err(haplak_db::refused("auth-unavailable")));
        assert!(!asked, "it doesn't count as an attempt");
        // One too long to be anybody's needs no turn, as it isn't hashed.
        let before = Instant::now();
        let long = "x".repeat(1 << 20);
        assert_eq!(hasher.check(&long, Some(&hash), || true).await, Ok(Checked::Wrong));
        assert_eq!(hasher.check(&long, Some(&hash), || false).await, Ok(Checked::Refused));
        assert!(before.elapsed() < Duration::from_millis(50));
        drop(busy);
        assert_eq!(hasher.check("correct horse", Some(&hash), || true).await, Ok(Checked::Right));
        assert_eq!(hasher.check("wrong horse", Some(&hash), || true).await, Ok(Checked::Wrong));
        assert_eq!(hasher.check("correct horse", None, || true).await, Ok(Checked::Wrong));
        assert_eq!(hasher.check("correct horse", Some(&hash), || false).await, Ok(Checked::Refused));
    }
}
