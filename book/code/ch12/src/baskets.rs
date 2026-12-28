//! Putting products in baskets and taking them out: each change one
//! transaction, writing one basket line, and giving the basket another half
//! an hour. The product's row isn't written: its stock counts what baskets
//! hold, and the database refuses a line that would hold more than is left.

use crate::pure::basket::{one_fewer, one_more};
use crate::pure::models::{Basket, BasketLine, Product};
use haplak::db::{Database, Error, Id, Ref};
use haplak::msg;
use std::io::Read;
use std::sync::Arc;
use std::time::Duration;

// ANCHOR: add
/// How long a basket may be left alone before it's emptied.
pub const IDLE: Duration = Duration::from_secs(30 * 60);

/// Puts one of a product in a basket. Refused (`Error::BelowSum`) if
/// baskets already hold all the shop has.
pub async fn add(
    db: &Arc<Database>,
    basket: String,
    product: u64,
) -> Result<(), Error> {
    let empty_at = db.now() + IDLE; // <1>
    let basket = Basket {
        id: basket,
        empty_at,
    };
    db.write_async(move |tx| {
        let found = tx.get::<Product, _>(&product)?;
        let Some(product) = found else {
            return Err(Error::Refused(msg!("app-no-such-product")));
        };
        tx.upsert(basket.clone())?; // <2>
        let key = (Id::of(&basket), Id::of(&product));
        let found = tx.get::<BasketLine, _>(&key)?;
        let line = one_more(found, Ref::of(&basket), Ref::of(&product));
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
    let empty_at = db.now() + IDLE;
    let basket = Basket {
        id: basket,
        empty_at,
    };
    let key = (Id::of(&basket), Id::<Product>::new(product)); // <1>
    db.write_async(move |tx| {
        let Some(line) = tx.get::<BasketLine, _>(&key)? else {
            return Ok(());
        };
        tx.update(basket.clone())?;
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
