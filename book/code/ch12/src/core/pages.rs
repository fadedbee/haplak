//! Pages of a list ordered by a key that more than one row may share (a
//! price): where a page starts.

// ANCHOR: cursor
/// How many products a page of the catalogue shows.
pub const PAGE: usize = 4;

/// Where a page starts: just after the last product of the page before,
/// given by its price and its id, since others may have the same price.
/// (The default is before every product: ids start at 1.)
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cursor {
    pub price: u64,
    pub id: u64,
}
// ANCHOR_END: cursor
