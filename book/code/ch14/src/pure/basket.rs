//! A basket's lines: one more of a product, or one fewer.

use crate::pure::models::{Basket, BasketLine, Product};
use haplak::db::Ref;

/// The session's key for the visitor's basket id.
pub const SESSION_KEY: &str = "basket";

// ANCHOR: lines
/// The line once one more of a product is in it: the line there was, or a
/// new one.
pub fn one_more(
    found: Option<BasketLine>,
    basket: Ref<Basket>,
    product: Ref<Product>,
) -> BasketLine {
    match found {
        Some(line) => BasketLine {
            quantity: line.quantity + 1,
            ..line
        },
        None => BasketLine {
            basket,
            product,
            quantity: 1,
        },
    }
}

/// The line once one is taken out of it: none, if that was the last.
pub fn one_fewer(line: BasketLine) -> Option<BasketLine> {
    let quantity = line.quantity.checked_sub(1).filter(|&n| n > 0)?;
    Some(BasketLine { quantity, ..line })
}
// ANCHOR_END: lines

/// What the lines cost, in pence, given each line's price.
pub fn total(prices: &[(u64, u32)]) -> u64 {
    prices.iter().map(|(pence, n)| pence * u64::from(*n)).sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use haplak::db::Date;

    #[test]
    fn lines_count_up_and_down() {
        let mut teapot = crate::pure::catalogue::first_products().remove(0);
        teapot.id = 1; // as if added
        let basket = Basket {
            id: "b".into(),
            empty_at: Date::new(2026, 12, 31).unwrap().at_hour(7),
        };
        let new = || (Ref::of(&basket), Ref::of(&teapot));
        let (b, p) = new();
        let one = one_more(None, b, p);
        assert_eq!(one.quantity, 1);
        let (b, p) = new();
        let two = one_more(Some(one), b, p);
        assert_eq!(two.quantity, 2);
        let back = one_fewer(two).expect("one is left");
        assert_eq!(back.quantity, 1);
        assert_eq!(one_fewer(back), None, "the last one: the line goes");
        assert_eq!(total(&[(2400, 2), (900, 1)]), 5700);
    }
}
