//! The first catalogue, written into an empty database.

use crate::pure::catalogue::first_products;
use crate::pure::models::Product;
use haplak::db::Database;

// ANCHOR: seed
/// Fills an empty catalogue with the first products, and says how many
/// it wrote. Every node runs it as it starts, but only the first to
/// commit writes anything: the rest find the products already there.
pub fn seed(db: &Database) -> Result<usize, haplak::db::Error> {
    let committed = db.write(|tx| {
        let empty = tx.is_empty::<Product>()?; // <1>
        if !empty {
            return Ok(0);
        }
        let products = first_products(); // <2>
        let count = products.len();
        for product in products {
            let product =
                tx.insert_serial(|id| Product { id, ..product })?; // <3>
            crate::search::index(tx, &product)?;
        }
        Ok(count)
    })?; // <4>
    Ok(committed.value)
}
// ANCHOR_END: seed
