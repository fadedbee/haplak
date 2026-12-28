//! Forgetting a customer, when they ask: one transaction that deletes
//! their personal data on every node at once.

use crate::pure::models::{Delivery, Order};
use haplak::auth::User;
use haplak::db::{Database, Error, Id, query};
use haplak::msg;
use std::sync::Arc;

// ANCHOR: forget
/// Forgets customer `id`: removes their account (with its email address,
/// ending every session) and everything haplak-auth keeps about them,
/// keeps their orders without their name or delivery address, and clears
/// the emails about them. How many orders it unlinked.
pub async fn forget(db: &Arc<Database>, id: u64) -> Result<usize, Error> {
    let forgotten = db
        .write_async(move |tx| {
            let Some(user) = tx.get::<User, _>(&id)? else {
                return Ok(0);
            };
            if user.admin {
                let admins = msg!("app-forget-admin");
                return Err(Error::Refused(admins)); // <1>
            }
            // ANCHOR: query
            let mine = Id::of(&user);
            let orders: Vec<Order> =
                tx.select(&query!(FROM Order WHERE customer = {mine}))?;
            // ANCHOR_END: query
            let count = orders.len();
            for order in orders {
                for address in tx.belonging_to::<Delivery>(&order)? {
                    tx.delete::<Delivery, _>(address.order.id())?; // <2>
                }
            }
            haplak::auth::remove_user(tx, id)?; // <3>
            Ok(count)
        })
        .await?;
    Ok(forgotten.value)
}
// ANCHOR_END: forget
