//! The search index, kept in step with the products in the same
//! transactions that write them, and finding products by it.

use crate::pure::models::{Product, Word};
use crate::pure::search::{prefix_range, words};
use haplak::db::{Error, Id, Ref, Tx};
use std::collections::BTreeSet;

// ANCHOR: index
/// The words a product is found by.
fn words_of(product: &Product) -> BTreeSet<String> {
    // A discontinued product isn't found: it has no words.
    if product.discontinued {
        return BTreeSet::new();
    }
    words(&format!("{} {}", product.name, product.description))
}

/// Makes the index agree with a product, new or changed, in `tx`: adds the
/// words it now has, and deletes those it no longer does.
pub fn index(tx: &mut Tx, product: &Product) -> Result<(), Error> {
    let mut missing = words_of(product);
    for row in tx.belonging_to::<Word>(product)? {
        if !missing.remove(&row.word) {
            tx.delete::<Word, _>(&(row.word, Id::of(product)))?; // <1>
        }
    }
    for word in missing {
        let product = Ref::of(product);
        tx.insert(Word { word, product })?; // <2>
    }
    Ok(())
}
// ANCHOR_END: index

// ANCHOR: find
/// The products with a word starting with each word of `query`, by name.
pub fn find(tx: &mut Tx, query: &str) -> Result<Vec<Product>, Error> {
    let mut matching: Option<BTreeSet<Ref<Product>>> = None;
    for word in words(query) {
        let (from, to) = prefix_range(&word);
        let range = (from, Id::new(0))..(to, Id::new(0)); // <1>
        let rows = tx.range::<Word>(range)?;
        let found: BTreeSet<Ref<Product>> =
            rows.into_iter().map(|row| row.product).collect();
        matching = Some(match matching {
            None => found,
            Some(before) => &before & &found, // <2>
        });
    }
    let mut products = Vec::new();
    for product in matching.unwrap_or_default() {
        products.push(tx.follow(&product)?); // <3>
    }
    products.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(products)
}
// ANCHOR_END: find
