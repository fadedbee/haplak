//! Stock levels, how many have been sold, and when a product may be
//! discontinued.

use crate::models::{Order, Product};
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

/// Products in the order the stock page lists them: the fewest in stock
/// first, then by name.
pub fn fewest_first(products: &mut [Product]) {
    products
        .sort_by(|a, b| a.stock.cmp(&b.stock).then(a.name.cmp(&b.name)));
}
// ANCHOR_END: low

// ANCHOR: sold
/// How many of product `code` the `orders` bought, over all their lines.
pub fn sold(code: &str, orders: &[Order]) -> u32 {
    let lines = orders.iter().flat_map(|order| &order.lines);
    lines
        .filter(|line| line.product.key() == code)
        .map(|line| line.quantity)
        .sum()
}
// ANCHOR_END: sold

// ANCHOR: discontinue
/// Whether a product may be discontinued: only once none is left, on the
/// shelf or in any basket. Then nobody can put one in a basket, or put one
/// back, so it stays at none for good.
pub fn can_discontinue(
    stock: u32,
    in_baskets: usize,
) -> Result<(), Message> {
    if stock > 0 {
        return Err(msg!("app-discontinue-has-stock", count = stock));
    }
    if in_baskets > 0 {
        let count = in_baskets as i64;
        return Err(msg!("app-discontinue-in-baskets", count = count));
    }
    Ok(())
}
// ANCHOR_END: discontinue

/// A product as an edit leaves it: discontinued, or not, as it was (the
/// form doesn't say), and refused if that would put stock on a
/// discontinued product.
pub fn keep_discontinued(
    product: &mut Product,
    current: &Product,
) -> Result<(), Message> {
    product.discontinued = current.discontinued;
    if product.discontinued && product.stock > 0 {
        return Err(msg!("app-stock-bring-back-first"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_product_with_none_anywhere_is_discontinued() {
        assert!(can_discontinue(0, 0).is_ok());
        let left = can_discontinue(2, 0).unwrap_err();
        assert_eq!(left.key, "app-discontinue-has-stock");
        let held = can_discontinue(0, 1).unwrap_err();
        assert_eq!(held.key, "app-discontinue-in-baskets");
    }

    #[test]
    fn an_edit_keeps_discontinued_and_adds_no_stock_to_it() {
        let mut current =
            crate::core::catalogue::first_products().remove(0);
        current.stock = 0;
        current.discontinued = true;
        let mut edited = current.clone();
        edited.discontinued = false;
        edited.stock = 0;
        assert!(keep_discontinued(&mut edited, &current).is_ok());
        assert!(edited.discontinued);
        edited.stock = 4;
        let refused = keep_discontinued(&mut edited, &current).unwrap_err();
        assert_eq!(refused.key, "app-stock-bring-back-first");
    }

    #[test]
    fn stock_never_falls_below_none() {
        assert_eq!(adjusted(1, -1), Some(0));
        assert_eq!(adjusted(0, -1), None);
        assert_eq!(adjusted(0, 3), Some(3));
    }
}
