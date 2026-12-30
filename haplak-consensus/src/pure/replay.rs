//! Replay protection: a sliding window per sender and stream, like IPsec's.
//!
//! Every frame carries the sender's incarnation and a counter on one of two
//! streams (see [`super::frame`]).  For each sender, a receiver remembers
//! the newest incarnation it has accepted and, per stream, the highest
//! counter plus which of the `WINDOW` counters below it have been seen.  A
//! frame is dropped if it comes from an older incarnation, is too far behind
//! the window, or has been seen before.  A newer incarnation starts afresh.
//! A dropped frame looks like a lost datagram, which the protocol survives.
//!
//! Windows are not persisted: a receiver that restarts accepts the sender's
//! current incarnation from wherever it is next heard.

use super::frame::Header;

/// Counters remembered below the highest one, per sender and stream.
pub const WINDOW: u64 = 4096;
const WORDS: usize = (WINDOW / 64) as usize;

#[derive(Clone, Debug)]
struct Window {
    /// The highest counter accepted (`None`: nothing yet).
    top: Option<u64>,
    /// Bit `s % WINDOW` is set when counter `s` (within the window) was seen.
    bits: [u64; WORDS],
}

impl Window {
    fn new() -> Window {
        Window { top: None, bits: [0; WORDS] }
    }

    fn bit(s: u64) -> (usize, u64) {
        let i = s % WINDOW;
        ((i / 64) as usize, 1 << (i % 64))
    }

    fn seen(&self, s: u64) -> bool {
        let (w, m) = Self::bit(s);
        self.bits[w] & m != 0
    }

    fn mark(&mut self, s: u64, on: bool) {
        let (w, m) = Self::bit(s);
        if on { self.bits[w] |= m } else { self.bits[w] &= !m }
    }

    fn would_accept(&self, s: u64) -> bool {
        match self.top {
            None => true,
            Some(top) if s > top => true,
            Some(top) if top - s >= WINDOW => false,
            Some(_) => !self.seen(s),
        }
    }

    fn accept(&mut self, s: u64) -> bool {
        match self.top {
            Some(top) if s > top => {
                if s - top >= WINDOW {
                    self.bits = [0; WORDS];
                } else {
                    for old in top + 1..s {
                        self.mark(old, false);
                    }
                }
            }
            Some(top) if top - s >= WINDOW => return false,
            Some(_) if self.seen(s) => return false,
            Some(_) => {
                self.mark(s, true);
                return true;
            }
            None => {}
        }
        self.top = Some(s);
        self.mark(s, true);
        true
    }
}

#[derive(Clone, Debug)]
struct Sender {
    inc: u32,
    streams: [Window; 3],
}

/// The windows of every peer, by node id.
#[derive(Clone, Debug)]
pub struct Replay {
    senders: Vec<Option<Sender>>,
}

impl Replay {
    pub fn new(n: usize) -> Replay {
        Replay { senders: vec![None; n] }
    }

    /// Whether [`Replay::accept`] would take a frame with this header, without
    /// recording it: an encrypted frame is checked before it is decrypted,
    /// and recorded only once it has been.
    pub fn would_accept(&self, h: &Header) -> bool {
        match self.senders.get(h.from as usize) {
            None => false,
            Some(None) => true,
            Some(Some(s)) if h.inc != s.inc => h.inc > s.inc,
            Some(Some(s)) => s.streams[h.stream as usize].would_accept(h.ctr),
        }
    }

    /// Whether a frame with this header is new.  Call it only for frames
    /// that are otherwise valid, so that forgeries cannot move the window.
    pub fn accept(&mut self, h: &Header) -> bool {
        let Some(slot) = self.senders.get_mut(h.from as usize) else { return false };
        match slot {
            Some(s) if h.inc < s.inc => return false,
            Some(s) if h.inc == s.inc => {}
            _ => *slot = Some(Sender { inc: h.inc, streams: [Window::new(), Window::new(), Window::new()] }),
        }
        let s = slot.as_mut().expect("set above");
        s.streams[h.stream as usize].accept(h.ctr)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pure::frame::Stream;

    /// A frame on the UDP stream.
    fn h(from: u16, inc: u32, ctr: u64) -> Header {
        Header { from, to: 0, inc, stream: Stream::Datagram, ctr, stamp: Default::default(), last: false }
    }

    /// A frame on the TCP stream.
    fn t(from: u16, inc: u32, ctr: u64) -> Header {
        Header { stream: Stream::Tcp, ..h(from, inc, ctr) }
    }

    #[test]
    fn repeats_are_dropped_and_reordering_within_the_window_is_not() {
        let mut r = Replay::new(3);
        assert!(r.accept(&h(1, 1, 10)), "the first frame from a sender sets its window");
        assert!(!r.accept(&h(1, 1, 10)), "repeat");
        assert!(r.accept(&h(1, 1, 5)), "late but new");
        assert!(!r.accept(&h(1, 1, 5)), "late repeat");
        assert!(r.accept(&h(1, 1, 11)));
        assert!(r.accept(&h(1, 1, 10 + WINDOW)), "a jump forward");
        assert!(!r.accept(&h(1, 1, 10)), "now too old");
        assert!(!r.accept(&h(1, 1, 11)), "the oldest counter in the window, already seen");
        assert!(r.accept(&h(1, 1, 12)), "inside the window and never seen");
        assert!(!r.accept(&h(1, 1, 10 + WINDOW)), "repeat after a jump");
        assert!(r.accept(&h(1, 1, 9 + WINDOW)), "the slot skipped by the jump is new");
    }

    #[test]
    fn a_jump_clears_the_bits_it_passes() {
        let mut r = Replay::new(1);
        for s in 0..WINDOW {
            assert!(r.accept(&h(0, 1, s)));
        }
        // These share bit positions with 1..=99, which were seen.
        assert!(r.accept(&h(0, 1, WINDOW + 100)));
        for s in WINDOW + 1..WINDOW + 100 {
            assert!(r.accept(&h(0, 1, s)), "{s}");
        }
        assert!(r.accept(&h(0, 1, 100 + 3 * WINDOW)), "a jump of more than a window");
        assert!(r.accept(&h(0, 1, 101 + 2 * WINDOW)), "the bottom of the new window");
        assert!(!r.accept(&h(0, 1, 100 + 2 * WINDOW)), "below it");
    }

    #[test]
    fn incarnations_and_streams_and_senders_are_separate() {
        let mut r = Replay::new(3);
        assert!(r.accept(&h(1, 2, 0)));
        assert!(r.accept(&t(1, 2, 0)), "the TCP stream has its own counters");
        assert!(r.accept(&h(2, 2, 0)), "so does every sender");
        assert!(!r.accept(&h(1, 1, 99)), "an older incarnation");
        assert!(r.accept(&h(1, 3, 0)), "a newer incarnation starts afresh");
        assert!(!r.accept(&h(1, 2, 1)), "and the previous one is now old");
        assert!(!r.accept(&h(1, 3, 0)));
        assert!(r.accept(&t(1, 3, 0)), "the new incarnation's TCP stream is fresh too");
        assert!(!r.accept(&h(3, 1, 0)), "an unknown sender");
    }

    #[test]
    fn would_accept_agrees_with_accept_and_records_nothing() {
        let mut r = Replay::new(2);
        let mut rng = crate::pure::rng::Rng::from_key(&[3]);
        for _ in 0..20_000 {
            let f = Header { from: rng.below(3) as u16, to: 0, inc: 1 + rng.below(3) as u32, stream: Stream::Datagram, ctr: rng.below(3 * WINDOW), stamp: Default::default(), last: false };
            let peek = r.would_accept(&f);
            assert_eq!(r.would_accept(&f), peek, "peeking twice");
            assert_eq!(r.accept(&f), peek, "{f:?}");
        }
    }
}
