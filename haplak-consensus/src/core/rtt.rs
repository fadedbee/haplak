//! Round-trip times to each peer, measured from timestamps every frame
//! carries (as TCP's timestamps option does, RFC 7323), so that measuring
//! them sends nothing extra.
//!
//! Every frame to a peer carries a [`Stamp`]: the sender's clock (`ts`, in
//! microseconds, modulo 2^32), the newest `ts` it has received from that
//! peer (`echo`, 0 if none) and how long ago that arrived (`held`).  A frame
//! whose `echo` is one of this node's `ts` gives a round trip of
//! `now - echo - held`, all on this node's own clock, so the two clocks need
//! not agree.  Every frame is a sample, so an idle pair measures at least
//! once a heartbeat, and a busy pair constantly.
//!
//! * **Datagrams only.**  A TCP frame may have queued behind large ones, so
//!   only frames that came by UDP are echoed and measured (TCP frames still
//!   carry a stamp, which is ignored).
//! * **Restarts.**  The clock is the stamp clock: wall-clock time when the
//!   node started, plus the time since, so it carries on across restarts.  An
//!   echo of a `ts` from before this incarnation first sent to the peer (a
//!   peer still echoing what an earlier incarnation sent) is ignored.
//! * **What is kept.**  A smoothed round trip (each sample weighs 1/8, as
//!   TCP's SRTT), and the lowest sample of the last minute (of the current
//!   30 s window and the one before it): the path's own delay, without
//!   queueing.

/// The timestamps every frame carries (see the module documentation).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stamp {
    /// The sender's stamp clock, in µs modulo 2^32; never 0.
    pub ts: u32,
    /// The newest `ts` the sender has received from the receiver; 0: none.
    pub echo: u32,
    /// How long ago, in µs, the sender received `echo`.
    pub held: u32,
    /// The sender's clock (its system clock, which `ts` doesn't follow when
    /// it is set), in ms since the Unix epoch, so the receiver can estimate
    /// how far apart their clocks are (see [`super::clock`]).  0: unknown.
    pub clock: u64,
}

/// The length of a window for the minimum, in µs.
pub const WINDOW_US: u64 = 30_000_000;
/// Samples, and echoes held, longer than this are ignored, in µs.
pub const MAX_US: u32 = 60_000_000;

/// Round trips to one peer.
#[derive(Clone, Debug, Default)]
pub struct Rtt {
    /// The newest `ts` received from the peer (by UDP), and when.
    heard: Option<(u32, u64)>,
    /// When this incarnation first sent the peer a frame.
    first_sent: Option<u64>,
    /// The smoothed round trip, in µs.
    smoothed: Option<u32>,
    /// The window (`clock / WINDOW_US`) of `min.0`, the lowest sample in it,
    /// and `min.1`, the lowest in the window before.
    window: u64,
    min: (Option<u32>, Option<u32>),
}

impl Rtt {
    /// The stamp for a frame sent to the peer at `clock` (µs).
    pub fn stamp(&mut self, clock: u64) -> Stamp {
        self.first_sent.get_or_insert(clock);
        let ts = (clock as u32).max(1);
        let ms = clock / 1000;
        match self.heard {
            Some((echo, at)) => Stamp { ts, echo, held: (clock - at).min(u32::MAX as u64) as u32, clock: ms },
            None => Stamp { ts, echo: 0, held: 0, clock: ms },
        }
    }

    /// Notes a stamp received from the peer at `clock`, by UDP.
    pub fn on_stamp(&mut self, clock: u64, s: Stamp) {
        if s.echo != 0
            && let Some(first) = self.first_sent
        {
            let age = (clock as u32).wrapping_sub(s.echo);
            let since_first = (clock - first).min(u32::MAX as u64) as u32;
            if s.held <= MAX_US && s.held <= age && age <= since_first && age - s.held <= MAX_US {
                self.sample(clock, age - s.held);
            }
        }
        if s.ts != 0 {
            self.heard = Some((s.ts, clock));
        }
    }

    fn sample(&mut self, clock: u64, rtt: u32) {
        self.smoothed = Some(match self.smoothed {
            None => rtt,
            Some(old) => (old as i64 + (rtt as i64 - old as i64) / 8) as u32,
        });
        let w = clock / WINDOW_US;
        self.min = match w.saturating_sub(self.window) {
            0 => (Some(self.min.0.map_or(rtt, |m| m.min(rtt))), self.min.1),
            1 => (Some(rtt), self.min.0),
            _ => (Some(rtt), None),
        };
        self.window = w;
    }

    /// The smoothed round trip, in µs, once measured.
    pub fn smoothed_us(&self) -> Option<u32> {
        self.smoothed
    }

    /// The lowest round trip measured in the last minute (30 to 60 s), in µs.
    pub fn min_us(&self, clock: u64) -> Option<u32> {
        match (clock / WINDOW_US).saturating_sub(self.window) {
            0 => match self.min {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            },
            1 => self.min.0,
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T0: u64 = 1_700_000_000_000_000; // a wall-clock start, in µs

    /// Two peers' views, with a one-way delay of `d` µs and the reply sent
    /// `hold` µs after the frame it answers arrived.
    fn exchange(a: &mut Rtt, b: &mut Rtt, at: u64, d: u64, hold: u64) -> u64 {
        let s = a.stamp(at);
        b.on_stamp(at + d, s);
        let r = b.stamp(at + d + hold);
        a.on_stamp(at + 2 * d + hold, r);
        at + 2 * d + hold
    }

    #[test]
    fn measures_the_round_trip_without_the_time_held() {
        let (mut a, mut b) = (Rtt::default(), Rtt::default());
        assert_eq!(a.stamp(T0).echo, 0, "nothing to echo yet");
        let t = exchange(&mut a, &mut b, T0 + 10, 40_000, 900_000);
        assert_eq!(a.smoothed_us(), Some(80_000), "two 40 ms trips; the 0.9 s held is left out");
        assert_eq!(a.min_us(t), Some(80_000));
        assert_eq!(b.smoothed_us(), None, "b has had nothing echoed yet");
        // b measures from a's next frame, which echoes b's reply.
        let s = a.stamp(t + 5_000);
        b.on_stamp(t + 5_000 + 40_000, s);
        assert_eq!(b.smoothed_us(), Some(80_000));
    }

    #[test]
    fn smooths_and_keeps_the_minutes_lowest() {
        let (mut a, mut b) = (Rtt::default(), Rtt::default());
        let mut t = T0 - T0 % WINDOW_US; // the start of a window
        t = exchange(&mut a, &mut b, t, 50_000, 0);
        t = exchange(&mut a, &mut b, t, 10_000, 0);
        assert_eq!(a.smoothed_us(), Some(100_000 - 80_000 / 8), "1/8 of the way to 20 ms");
        assert_eq!(a.min_us(t), Some(20_000));
        // In the next window, the last one's minimum still counts...
        t = exchange(&mut a, &mut b, t + WINDOW_US, 30_000, 0);
        assert_eq!(a.min_us(t), Some(20_000));
        // ...but not in the one after, and with no samples it lapses.
        t = exchange(&mut a, &mut b, t + WINDOW_US, 30_000, 0);
        assert_eq!(a.min_us(t), Some(60_000));
        assert_eq!(a.min_us(t + WINDOW_US), Some(60_000));
        assert_eq!(a.min_us(t + 2 * WINDOW_US), None);
        assert!(a.smoothed_us().is_some(), "the smoothed value stays");
    }

    #[test]
    fn the_clock_may_wrap() {
        let (mut a, mut b) = (Rtt::default(), Rtt::default());
        let t = T0 - T0 % (1 << 32) + (1 << 32) - 1_000; // 1 ms before ts wraps
        exchange(&mut a, &mut b, t, 3_000, 0);
        assert_eq!(a.smoothed_us(), Some(6_000));
        let mut c = Rtt::default();
        assert_eq!(c.stamp(T0 - T0 % (1 << 32)).ts, 1, "ts is never 0");
    }

    #[test]
    fn ignores_stale_and_absurd_echoes() {
        let (mut a, mut b) = (Rtt::default(), Rtt::default());
        exchange(&mut a, &mut b, T0, 1_000, 0);
        // a restarts: b still echoes the old incarnation's ts.
        let mut a2 = Rtt::default();
        let stale = b.stamp(T0 + 5_000_000);
        a2.on_stamp(T0 + 5_001_000, stale);
        assert_eq!(a2.smoothed_us(), None, "nothing sent yet in this incarnation");
        a2.stamp(T0 + 5_002_000);
        let stale = b.stamp(T0 + 5_003_000);
        a2.on_stamp(T0 + 5_004_000, stale);
        assert_eq!(a2.smoothed_us(), None, "an echo from before the first frame sent");
        // Held for longer than it took: a lie, or a broken clock.
        let mut c = Rtt::default();
        let s = c.stamp(T0);
        c.on_stamp(T0 + 1_000, Stamp { ts: 9, echo: s.ts, held: 2_000, clock: 0 });
        assert_eq!(c.smoothed_us(), None);
        c.on_stamp(T0 + 2_000, Stamp { ts: 10, echo: s.ts, held: 1_000, clock: 0 });
        assert_eq!(c.smoothed_us(), Some(1_000));
    }
}
