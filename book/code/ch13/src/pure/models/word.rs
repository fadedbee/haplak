//! The search index: a row for each word of each product.

use super::Product;
use haplak::db::Ref;
use serde::{Deserialize, Serialize};

// ANCHOR: word
/// A word of a product's name or description. Its key is the word, then
/// the product, so the rows for a word, or for words beginning with some
/// letters, are side by side in key order.
#[haplak::model(table_id = 7, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Word {
    #[primary_key]
    pub word: String,
    #[primary_key]
    #[reference(on_delete = "cascade")]
    pub product: Ref<Product>,
}
// ANCHOR_END: word
