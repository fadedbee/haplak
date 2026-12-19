//! A basket's lines: putting products in and taking them out.

use crate::models::{Line, Product};
use haplak::db::{Id, Ref};

/// The session's key for the visitor's basket id.
pub const SESSION_KEY: &str = "basket";

// ANCHOR: lines
/// Puts one more of a product in the lines.
pub fn put_in(lines: &mut Vec<Line>, product: Ref<Product>) {
    match lines.iter_mut().find(|line| line.product == product) {
        Some(line) => line.quantity += 1,
        None => lines.push(Line {
            product,
            quantity: 1,
        }),
    }
}

/// Takes one of a product (named by an id from the page) out of the
/// lines: the line's reference to it, or none if there was none.
pub fn take_out(
    lines: &mut Vec<Line>,
    product: Id<Product>,
) -> Option<Ref<Product>> {
    let at = lines.iter().position(|line| line.product == product)?;
    let product = lines[at].product;
    lines[at].quantity -= 1;
    if lines[at].quantity == 0 {
        lines.remove(at);
    }
    Some(product)
}
// ANCHOR_END: lines

/// What the lines cost, in pence, given each line's price.
pub fn total(prices: &[(u64, u32)]) -> u64 {
    prices.iter().map(|(pence, n)| pence * u64::from(*n)).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_count_up_and_down() {
        let mut products = crate::core::catalogue::first_products();
        (products[0].id, products[1].id) = (1, 2); // as if added
        let (teapot, towel) =
            (Ref::of(&products[0]), Ref::of(&products[1]));
        let mut lines = Vec::new();
        put_in(&mut lines, teapot);
        put_in(&mut lines, teapot);
        put_in(&mut lines, towel);
        assert_eq!(lines[0].quantity, 2);
        assert_eq!(take_out(&mut lines, *towel.id()), Some(towel));
        assert_eq!(take_out(&mut lines, *towel.id()), None);
        assert_eq!(lines.len(), 1);
        assert_eq!(total(&[(2400, 2), (900, 1)]), 5700);
    }
}
