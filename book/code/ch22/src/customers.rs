//! Forgetting a customer, when they ask: one transaction that deletes
//! their personal data on every node at once.

use crate::models::{Order, OrderIndex};
use haplak::auth::User;
use haplak::db::{Database, Error, Id};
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
            let mine = Id::of(&user);
            let orders = tx.all_by(OrderIndex::customer, &mine)?;
            let count = orders.len();
            for mut order in orders {
                order.delivery = None; // <2>
                tx.update::<Order>(order)?;
            }
            haplak::auth::remove_user(tx, id)?; // <3>
            Ok(count)
        })
        .await?;
    Ok(forgotten.value)
}
// ANCHOR_END: forget
