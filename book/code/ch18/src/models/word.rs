//! The search index: a row for each word of each product.

use serde::{Deserialize, Serialize};

// ANCHOR: word
/// A word of a product's name or description. Its key is the word, then
/// the product's code, so the rows for a word, or for words beginning
/// with some letters, are side by side in key order. The code is a plain
/// `String`, not a `Ref`: these rows are made from the product, in the
/// transactions that write it, so they can't name one that isn't there,
/// and a check would cost an index for nothing.
#[haplak::model(table_id = 5, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Word {
    #[primary_key]
    pub key: (String, String),
}
// ANCHOR_END: word
