//! Pieces of page the shop shows in more than one place: components.

use crate::core::paths;
use crate::models::Product;

// ANCHOR: card
/// A product as lists show it: its picture, its name (a link to its page),
/// its price, and how many are left. In a template:
/// `<.product_card product={p}/>`.
#[derive(haplak::Template)]
#[template("components/product_card.heex")]
pub struct ProductCard<'a> {
    pub product: &'a Product,
}
// ANCHOR_END: card
