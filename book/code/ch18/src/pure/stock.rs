//! Stock levels, and when a product may be discontinued.

use crate::pure::models::Stock;
use haplak::msg;
use haplak::view::Message;

// ANCHOR: adjusted
/// A stock level after `by` more (or, if negative, fewer), or `None` if
/// that would be fewer than none.
pub fn adjusted(stock: u32, by: i32) -> Option<u32> {
    stock.checked_add_signed(by)
}
// ANCHOR_END: adjusted

// ANCHOR: low
/// Few enough to order more.
pub const LOW: u32 = 3;

/// Products in the order the stock page lists them: the fewest first, then
/// by name.
pub fn fewest_first(products: &mut [Stock]) {
    products
        .sort_by(|a, b| a.stock.cmp(&b.stock).then(a.name.cmp(&b.name)));
}
// ANCHOR_END: low

// ANCHOR: discontinue
/// Whether a product may be discontinued: only once the shop has none.
/// Its stock counts those in baskets too, so then no basket holds one, and
/// none can be put in one.
pub fn can_discontinue(stock: u32) -> Result<(), Message> {
    if stock > 0 {
        return Err(msg!("app-discontinue-has-stock", count = stock));
    }
    Ok(())
}
// ANCHOR_END: discontinue

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_product_with_none_left_is_discontinued() {
        assert!(can_discontinue(0).is_ok());
        let left = can_discontinue(2).unwrap_err();
        assert_eq!(left.key, "app-discontinue-has-stock");
    }

    #[test]
    fn stock_never_falls_below_none() {
        assert_eq!(adjusted(1, -1), Some(0));
        assert_eq!(adjusted(0, -1), None);
        assert_eq!(adjusted(0, 3), Some(3));
    }
}
