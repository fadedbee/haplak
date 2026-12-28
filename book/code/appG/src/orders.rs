//! Placing an order: one transaction that turns a basket into an order,
//! and queues its confirmation email.

use crate::pure::checkout::{Address, Item};
use crate::pure::models::{Basket, BasketLine, Order, Product};
use haplak::auth::User;
use haplak::db::{
    AgreedTime, Database, Date, Error, Freshness, Id, Ref, Tx, query,
};
use haplak::mail::Mail;
use haplak::msg;
use haplak::view::{Lang, Money, TextTemplate};
use std::sync::Arc;

/// An order about to be placed: everything decided before its
/// transaction, which only checks and writes.
pub struct Placing {
    pub basket: String,
    pub customer: Ref<User>,
    /// What the customer was shown, and agreed to buy.
    pub items: Vec<Item>,
    pub total_pence: u64,
    /// The day it's placed, from the cluster's clock: decided before the
    /// transaction, like the rest.
    pub placed_on: Date,
    pub payment: String,
    /// The delivery address.
    pub delivery: Address,
    /// The confirmation: its id chosen, but not its text, which names the
    /// order's number.
    pub confirmation: Mail,
    /// The confirmation's text, but for the number, in the customer's
    /// language.
    pub text: OrderMail,
    pub lang: Lang,
}

// ANCHOR: place
/// Places an order: the basket becomes the order, its products leave the
/// stock, and the confirmation email is queued, in one transaction.
/// Refused if the basket is no longer what the customer was shown.
pub async fn place(
    db: &Arc<Database>,
    placing: Placing,
) -> Result<Order, Error> {
    let placed = db
        .write_async(move |tx| {
            let now = items_in(tx, &placing.basket)?; // <1>
            if now.is_empty() || now != placing.items {
                let changed = msg!("app-checkout-changed");
                return Err(Error::Refused(changed)); // <2>
            }
            let order = tx.insert_serial(|id| Order {
                id, // <3>
                customer: Some(placing.customer),
                total_pence: placing.total_pence,
                placed_at: AgreedTime::on_commit(), // <4>
                placed_on: placing.placed_on,
                payment: placing.payment.clone(),
            })?;
            tx.insert(placing.delivery.clone().delivery_of(&order))?;
            for item in now {
                let mut product = tx.follow(&item.product)?;
                product.stock -= item.quantity; // <5>
                tx.update(product)?;
                tx.insert(item.line_of(&order))?; // <6>
            }
            tx.delete::<Basket, _>(&placing.basket)?; // <7>
            let text = placing.text.render(order.id, &placing.lang); // <8>
            placing.confirmation.text(&text).queue(tx)?; // <9>
            Ok(order)
        })
        .await?;
    Ok(placed.value)
}
// ANCHOR_END: place

// ANCHOR: mail
/// The order confirmation's text. All but the order's number is decided
/// before the transaction, so rendering it there is pure: a retry writes
/// the same email.
#[derive(haplak::TextTemplate, Clone)]
#[text_template("mail/order.txt")]
pub struct OrderMail {
    pub name: String,
    /// The order's number, as shown: `1042`.
    pub number: String,
    pub lines: String,
    pub total: Money,
}

impl OrderMail {
    /// The text, for order number `id`.
    pub fn render(&self, id: u64, lang: &Lang) -> String {
        let mail = OrderMail {
            number: id.to_string(),
            ..self.clone()
        };
        mail.render_text(lang)
    }
}
// ANCHOR_END: mail

/// What a basket holds, at its products' prices now, as this node has them.
pub async fn items_of(
    db: &Arc<Database>,
    basket: String,
) -> Result<Vec<Item>, Error> {
    db.read_async(Freshness::Local, move |tx| items_in(tx, &basket))
        .await
}

// ANCHOR: items
/// What a basket holds, read in a transaction (or a read).
fn items_in(tx: &mut Tx, basket: &str) -> Result<Vec<Item>, Error> {
    let basket = Id::<Basket>::new(basket.to_string());
    let held: Vec<(BasketLine, Product)> = tx.select(&query!(
        FROM BasketLine JOIN Product // <1>
        WHERE BasketLine.basket = {basket} // <2>
    ))?;
    let items = held.iter();
    Ok(items.map(|(l, p)| Item::new(p, l.quantity)).collect())
}
// ANCHOR_END: items
