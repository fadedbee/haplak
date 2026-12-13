//! Interval summary register (the paper's Algorithm 3, the constant-space
//! specialisation of Algorithm 2).
//!
//! One ISR exists per (recorder, slot).  `nil` is represented by `None`, and
//! because `None < Some(_)` the aggregate combinator is simply `max`.

use super::types::{Proposal, Step};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Isr {
    /// `S`: current logical clock step, initially 0.
    pub step: Step,
    /// `F_c`: first value received in the current step.
    pub first: Option<Proposal>,
    /// `A_c`: maximum value seen in the current step.
    pub cur_agg: Option<Proposal>,
    /// `A_p`: maximum value seen in the immediately prior step.
    pub prev_agg: Option<Proposal>,
}

/// The `(s', f', a')` summary returned by `record`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Summary {
    pub step: Step,
    pub first: Option<Proposal>,
    pub agg: Option<Proposal>,
}

impl Isr {
    /// `record(s, v) -> (s', f', a')`.
    ///
    /// Values for an obsolete step (`s < S`) are discarded; the caller still
    /// gets the current summary, which tells it that it has fallen behind.
    pub fn record(&mut self, s: Step, v: Proposal) -> Summary {
        if s == self.step {
            if self.cur_agg.as_ref().is_none_or(|a| v > *a) {
                self.cur_agg = Some(v);
            }
        } else if s > self.step {
            self.prev_agg = if s == self.step + 1 { self.cur_agg.take() } else { None };
            self.step = s;
            self.first = Some(v.clone());
            self.cur_agg = Some(v);
        }
        Summary { step: self.step, first: self.first.clone(), agg: self.prev_agg.clone() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::types::{CmdId, Command, NodeId};

    fn p(priority: u64, proposer: NodeId) -> Proposal {
        Proposal { stamp: 0,
            priority,
            proposer,
            cmds: vec![Command { id: CmdId { node: proposer, inc: 0, seq: 0 }, key: None, text: String::new(), items: Vec::new() }],
        }
    }

    #[test]
    fn first_aggregate_and_prior() {
        let mut isr = Isr::default();
        let r = isr.record(4, p(5, 1));
        assert_eq!((r.step, r.first, r.agg), (4, Some(p(5, 1)), None));
        let r = isr.record(4, p(9, 2));
        assert_eq!(r.first, Some(p(5, 1)), "first value is sticky");
        let r = isr.record(4, p(3, 3));
        assert_eq!(r.first, Some(p(5, 1)));
        // advance exactly one step: the aggregate of step 4 becomes the prior aggregate
        let r = isr.record(5, p(1, 0));
        assert_eq!((r.step, r.first, r.agg), (5, Some(p(1, 0)), Some(p(9, 2))));
        // obsolete step is discarded
        let r = isr.record(4, p(99, 4));
        assert_eq!((r.step, r.first, r.agg), (5, Some(p(1, 0)), Some(p(9, 2))));
        // skipping a step forgets the prior aggregate
        let r = isr.record(7, p(2, 2));
        assert_eq!((r.step, r.agg), (7, None));
    }
}
