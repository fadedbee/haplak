//! The first catalogue, written into an empty database.

use crate::core::catalogue::first_products;
use crate::models::Product;
use haplak::db::Database;

// ANCHOR: seed
/// Fills an empty catalogue with the first products, and says how many
/// it wrote. Every node runs it as it starts, but only the first to
/// commit writes anything: the rest find the products already there.
pub fn seed(
    db: &Database,
    now_ms: u64,
) -> Result<usize, haplak::db::Error> {
    let committed = db.write(|tx| {
        let empty = tx.is_empty::<Product>()?; // <1>
        if !empty {
            return Ok(0);
        }
        let products = first_products(); // <2>
        let count = products.len();
        for mut product in products {
            product.added_ms = now_ms;
            crate::search::index(tx, &product)?;
            tx.insert(product)?; // <3>
        }
        Ok(count)
    })?; // <4>
    Ok(committed.value)
}
// ANCHOR_END: seed
