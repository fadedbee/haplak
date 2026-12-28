//! Putting products in baskets and taking them out: each change one
//! transaction, writing one basket line. The product's row isn't written:
//! its stock counts what baskets hold, and the database refuses a line
//! that would hold more than is left.

use crate::pure::basket::{one_fewer, one_more};
use crate::pure::models::{Basket, BasketLine, Product};
use haplak::db::{Database, Error, Id, Ref};
use haplak::msg;
use std::io::Read;
use std::sync::Arc;

// ANCHOR: add
/// Puts one of a product in a basket. Refused (`Error::BelowSum`) if
/// baskets already hold all the shop has.
pub async fn add(
    db: &Arc<Database>,
    basket: String,
    product: u64,
) -> Result<(), Error> {
    db.write_async(move |tx| {
        let found = tx.get::<Product, _>(&product)?;
        let Some(product) = found else {
            return Err(Error::Refused(msg!("app-no-such-product")));
        };
        let held = match tx.get::<Basket, _>(&basket)? {
            Some(held) => held,
            None => {
                let new = Basket { id: basket.clone() }; // <1>
                tx.insert(new.clone())?;
                new
            }
        };
        let key = (Id::of(&held), Id::of(&product)); // <2>
        let found = tx.get::<BasketLine, _>(&key)?;
        let line = one_more(found, Ref::of(&held), Ref::of(&product));
        tx.upsert(line)?; // <3>
        Ok(())
    })
    .await?; // <4>
    Ok(())
}
// ANCHOR_END: add

// ANCHOR: remove
/// Takes one of a product out of a basket.
pub async fn remove(
    db: &Arc<Database>,
    basket: String,
    product: u64,
) -> Result<(), Error> {
    let basket = Id::<Basket>::new(basket); // <1>
    let key = (basket, Id::<Product>::new(product));
    db.write_async(move |tx| {
        let Some(line) = tx.get::<BasketLine, _>(&key)? else {
            return Ok(());
        };
        match one_fewer(line) {
            Some(fewer) => drop(tx.update(fewer)?),
            None => drop(tx.delete::<BasketLine, _>(&key)?), // <2>
        }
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
