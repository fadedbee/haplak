//! The search index, kept in step with the products in the same
//! transactions that write them, and finding products by it.

use crate::core::search::{prefix_range, words};
use crate::models::{Product, Word};
use haplak::db::{Error, Tx};
use std::collections::BTreeSet;

/// A product's index keys: each of its words, with its code.
fn keys(product: &Product) -> BTreeSet<(String, String)> {
    // A discontinued product isn't found: it has no words.
    if product.discontinued {
        return BTreeSet::new();
    }
    let text = format!("{} {}", product.name, product.description);
    let words = words(&text).into_iter();
    words.map(|word| (word, product.code.clone())).collect()
}

// ANCHOR: index
/// Adds a new product's words to the index, in `tx`.
pub fn index(tx: &mut Tx, product: &Product) -> Result<(), Error> {
    for key in keys(product) {
        tx.put(Word { key })?;
    }
    Ok(())
}

/// Changes the index from a product's old words to its new ones, in `tx`.
pub fn reindex(
    tx: &mut Tx,
    old: &Product,
    new: &Product,
) -> Result<(), Error> {
    let (before, after) = (keys(old), keys(new));
    for gone in before.difference(&after) {
        tx.delete::<Word, _>(gone)?;
    }
    for added in after.difference(&before) {
        tx.put(Word { key: added.clone() })?;
    }
    Ok(())
}
// ANCHOR_END: index

// ANCHOR: find
/// The products with a word starting with each word of `query`, by name.
pub fn find(tx: &mut Tx, query: &str) -> Result<Vec<Product>, Error> {
    let mut codes: Option<BTreeSet<String>> = None;
    for word in words(query) {
        let (from, to) = prefix_range(&word);
        let range = (from, String::new())..(to, String::new()); // <1>
        let rows = tx.range::<Word>(range)?;
        let found: BTreeSet<String> =
            rows.into_iter().map(|w| w.key.1).collect();
        codes = Some(match codes {
            None => found,
            Some(before) => &before & &found, // <2>
        });
    }
    let mut products = Vec::new();
    for code in codes.unwrap_or_default() {
        if let Some(product) = tx.get::<Product, _>(&code)? {
            products.push(product);
        }
    }
    products.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(products)
}
// ANCHOR_END: find
