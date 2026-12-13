//! Pages of a list ordered by a key that more than one row may share (a
//! price): where the next page starts.

// ANCHOR: cursor
/// How many products a page of the catalogue shows.
pub const PAGE: usize = 4;

/// Where a page starts: at the first row with this price, less the `skip`
/// rows at that price that earlier pages showed. (Rows with equal keys are
/// in order of their primary key, so the ones already shown come first.)
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cursor {
    pub price: u64,
    pub skip: usize,
}

impl Cursor {
    /// Where the page after this one starts, given the prices this page
    /// showed, in order.
    pub fn next(self, prices: &[u64]) -> Cursor {
        let Some(&last) = prices.last() else {
            return self;
        };
        let at_last = prices.iter().filter(|&&p| p == last).count();
        let before = if last == self.price { self.skip } else { 0 };
        Cursor {
            price: last,
            skip: before + at_last,
        }
    }
}
// ANCHOR_END: cursor

#[cfg(test)]
mod tests {
    use super::*;

    // ANCHOR: tests
    #[test]
    fn a_page_ending_among_equal_prices_skips_those_it_showed() {
        let first = Cursor::default();
        let second = first.next(&[900, 1800, 1950, 1950]);
        assert_eq!(
            second,
            Cursor {
                price: 1950,
                skip: 2
            }
        );
        // A page of nothing but that price: the skip grows.
        let third = second.next(&[1950, 1950, 1950, 1950]);
        assert_eq!(
            third,
            Cursor {
                price: 1950,
                skip: 6
            }
        );
        let fourth = third.next(&[1950, 2200]);
        assert_eq!(
            fourth,
            Cursor {
                price: 2200,
                skip: 1
            }
        );
    }
    // ANCHOR_END: tests
}
