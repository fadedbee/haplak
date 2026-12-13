//! Stock levels.

// ANCHOR: adjusted
/// A stock level after `by` more (or, if negative, fewer), or `None` if
/// that would be fewer than none.
pub fn adjusted(stock: u32, by: i32) -> Option<u32> {
    stock.checked_add_signed(by)
}
// ANCHOR_END: adjusted

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stock_never_falls_below_none() {
        assert_eq!(adjusted(1, -1), Some(0));
        assert_eq!(adjusted(0, -1), None);
        assert_eq!(adjusted(0, 3), Some(3));
    }
}
