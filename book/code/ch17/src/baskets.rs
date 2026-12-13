//! Putting products in baskets and taking them out: each change one
//! transaction, which moves stock between the shop's shelves and the
//! basket.

use crate::core::basket::{put_in, take_out};
use crate::models::{Basket, Product};
use haplak::db::{Database, Error, Id, Ref};
use haplak::msg;
use std::io::Read;
use std::sync::Arc;

// ANCHOR: add
/// Puts one of a product in a basket, taking it from the shop's stock.
pub async fn add(
    db: &Arc<Database>,
    basket: String,
    code: String,
    now_ms: u64,
) -> Result<(), Error> {
    db.write_async(move |tx| {
        let found = tx.get::<Product, _>(&code)?;
        let Some(mut product) = found else {
            return Err(Error::Refused(msg!("app-no-such-product")));
        };
        if product.discontinued {
            return Err(Error::Refused(msg!("app-product-discontinued")));
        }
        let Some(left) = product.stock.checked_sub(1) else {
            return Err(Error::Refused(msg!("app-sold-out"))); // <1>
        };
        product.stock = left;
        let mut held = tx.get::<Basket, _>(&basket)?.unwrap_or(Basket {
            id: basket.clone(),
            lines: Vec::new(),
            changed_ms: now_ms,
        });
        put_in(&mut held.lines, &Ref::of(&product));
        held.changed_ms = now_ms; // <2>
        tx.update(product)?; // <3>
        tx.upsert(held)?;
        Ok(())
    })
    .await?; // <4>
    Ok(())
}
// ANCHOR_END: add

// ANCHOR: remove
/// Takes one of a product out of a basket, back into the shop's stock.
pub async fn remove(
    db: &Arc<Database>,
    basket: String,
    code: String,
    now_ms: u64,
) -> Result<(), Error> {
    let code = Id::<Product>::new(code); // <1>
    db.write_async(move |tx| {
        let Some(mut held) = tx.get::<Basket, _>(&basket)? else {
            return Ok(());
        };
        let Some(product) = take_out(&mut held.lines, &code) else {
            return Ok(());
        };
        held.changed_ms = now_ms;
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
