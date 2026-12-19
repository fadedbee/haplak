//! Putting products in baskets and taking them out: each change one
//! transaction, which moves stock between the shop's shelves and the
//! basket.

use crate::core::basket::{put_in, take_out};
use crate::models::{Basket, Product};
use haplak::db::{Database, Error, Id, Ref};
use haplak::msg;
use std::io::Read;
use std::sync::Arc;
use std::time::Duration;

// ANCHOR: add
/// How long a basket may be left alone before it's emptied.
pub const IDLE: Duration = Duration::from_secs(30 * 60);

/// Puts one of a product in a basket, taking it from the shop's stock.
pub async fn add(
    db: &Arc<Database>,
    basket: String,
    product: u64,
) -> Result<(), Error> {
    let empty_at = db.now() + IDLE; // <1>
    db.write_async(move |tx| {
        let found = tx.get::<Product, _>(&product)?;
        let Some(mut product) = found else {
            return Err(Error::Refused(msg!("app-no-such-product")));
        };
        if product.discontinued {
            return Err(Error::Refused(msg!("app-product-discontinued")));
        }
        let Some(left) = product.stock.checked_sub(1) else {
            return Err(Error::Refused(msg!("app-sold-out"))); // <2>
        };
        product.stock = left;
        let mut held = tx.get::<Basket, _>(&basket)?.unwrap_or(Basket {
            id: basket.clone(),
            lines: Vec::new(),
            empty_at,
        });
        put_in(&mut held.lines, Ref::of(&product));
        held.empty_at = empty_at; // <3>
        tx.update(product)?; // <4>
        tx.upsert(held)?;
        Ok(())
    })
    .await?; // <5>
    Ok(())
}
// ANCHOR_END: add

// ANCHOR: remove
/// Takes one of a product out of a basket, back into the shop's stock.
pub async fn remove(
    db: &Arc<Database>,
    basket: String,
    product: u64,
) -> Result<(), Error> {
    let product = Id::<Product>::new(product); // <1>
    let empty_at = db.now() + IDLE;
    db.write_async(move |tx| {
        let Some(mut held) = tx.get::<Basket, _>(&basket)? else {
            return Ok(());
        };
        let Some(product) = take_out(&mut held.lines, product) else {
            return Ok(());
        };
        held.empty_at = empty_at;
        let mut product = tx.follow(&product)?; // <2>
        product.stock += 1;
        tx.update(product)?;
        tx.update(held)?;
        Ok(())
    })
    .await?;
    Ok(())
}
// ANCHOR_END: remove

/// A new basket's id: 16 random bytes, as hex.
pub fn new_id() -> std::io::Result<String> {
    let mut bytes = [0u8; 16];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}
