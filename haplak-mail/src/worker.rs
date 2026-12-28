//! [`deliver`]: each node's worker, which takes turns with the other nodes to send what is
//! due (see [`crate::pure::outbox`]).
//!
//! It looks every second, and at once whenever the outbox changes. It claims an email (a
//! transaction), sends what it says, and records the outcome (another), deleting its
//! content once it is sent or given up on. Delivery is at least once: a node that dies
//! after sending but before recording leaves its claim to expire, and another sends it
//! again, with the same `Message-ID`.

use crate::pure::message::{Outgoing, message_id};
use crate::pure::outbox::{CLAIM, Email, EmailContent, EmailIndex};
use crate::mail::clear;
use crate::transport::Transport;
use haplak_db::{Database, Error, Freshness, Id};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// A running worker: [`stop`](Deliverer::stop) it before the database stops.
pub struct Deliverer {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Deliverer {
    /// Stops it, after the email it is sending, if any.
    pub fn stop(mut self) {
        self.halt();
    }

    fn halt(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for Deliverer {
    fn drop(&mut self) {
        self.halt();
    }
}

/// Starts this node's worker: emails go through `transport`, from `from`
/// (`App <app@example.com>`).
pub fn deliver(db: Arc<Database>, transport: Arc<dyn Transport>, from: String) -> Deliverer {
    let stop = Arc::new(AtomicBool::new(false));
    let halt = stop.clone();
    let thread = std::thread::Builder::new()
        .name("haplak-mail".into())
        .spawn(move || Worker { db, transport, from }.run(&halt))
        .expect("a thread for the mail worker");
    Deliverer { stop, thread: Some(thread) }
}

/// How long to wait before trying again to record what became of an email.
const RECORD_AGAIN: Duration = Duration::from_secs(1);

struct Worker {
    db: Arc<Database>,
    transport: Arc<dyn Transport>,
    from: String,
}

impl Worker {
    fn run(&self, stop: &AtomicBool) {
        let (me, nodes) = (self.db.node().id(), self.db.node().cluster_size());
        let mut changes = self.db.watch::<Email>(..).ok();
        while !stop.load(Ordering::Relaxed) {
            let now = self.db.now();
            let due = self.db.read(Freshness::Local, |tx| tx.range_by(EmailIndex::due_at, ..=now)).unwrap_or_default();
            for e in due.into_iter().filter(|e| e.may_claim(me, nodes, now)) {
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                self.attempt(&e.id, me, nodes, stop);
            }
            // Wait a second, or until the outbox changes.
            let until = Instant::now() + Duration::from_secs(1);
            while Instant::now() < until && !stop.load(Ordering::Relaxed) {
                if changes.as_mut().is_some_and(|w| w.try_next().is_some()) {
                    while changes.as_mut().is_some_and(|w| w.try_next().is_some()) {}
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }

    /// Claims email `id`, sends it, and records how it went.
    fn attempt(&self, id: &str, me: u16, nodes: usize, stop: &AtomicBool) {
        let began = Instant::now();
        let now = self.db.now();
        let claimed = self.db.write(|tx| {
            let mut e: Email = tx.get(id)?.ok_or_else(|| haplak_db::refused("mail-gone"))?;
            if !e.may_claim(me, nodes, now) {
                return Err(haplak_db::refused("mail-not-due")); // another node took it
            }
            e.claim(me, now);
            tx.update(e)?;
            tx.get::<EmailContent, _>(&Id::<Email>::new(id.to_string()))
        });
        let content = match claimed {
            Ok(c) => c.value,
            // Without a majority nothing can be claimed: it's looked at again in a second.
            Err(Error::Refused(_) | Error::NoMajority) => return,
            Err(err) => {
                eprintln!("n{me}: mail {id}: claiming: {err}");
                return;
            }
        };
        let outcome = content.map(|c| {
            let mail = Outgoing { message_id: message_id(id, &self.from), from: self.from.clone(), to: c.to, subject: c.subject, text: c.text, html: c.html };
            self.transport.send(&mail)
        });
        if let Some(Err(err)) = &outcome {
            eprintln!("n{me}: mail {id}: {}{}", if err.permanent { "failed for good: " } else { "failed: " }, err.error);
        }
        let now = self.db.now();
        let record = || self.db.write(|tx| {
            let Some(mut e) = tx.get::<Email, str>(id)? else { return Ok(()) };
            if !e.claimed_by(me) {
                return Ok(()); // the claim expired, and another node took it
            }
            match &outcome {
                Some(Ok(provider_id)) => e.sent(me, provider_id.clone()),
                Some(Err(err)) => e.failed(now, err.permanent),
                None => e.forgotten(),
            }
            if e.done() {
                clear(tx, id)?;
            }
            tx.update(e)?;
            Ok(())
        });
        // The majority may be missing for a while. Until this is recorded, the claim keeps the
        // other nodes from sending the email again.
        while let Err(err) = record() {
            let undecided = matches!(err, Error::NoMajority | Error::OutcomeUnknown { .. } | Error::Conflict { .. });
            if !undecided || stop.load(Ordering::Relaxed) || began.elapsed() + RECORD_AGAIN > CLAIM {
                eprintln!("n{me}: mail {id}: recording the outcome: {err}");
                return;
            }
            std::thread::sleep(RECORD_AGAIN);
        }
    }
}
