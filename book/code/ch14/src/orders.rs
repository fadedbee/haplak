//! Placing an order: one transaction that turns a basket into an order,
//! and queues its confirmation email.

use crate::core::checkout::order_lines;
use crate::models::{Address, Basket, Order, OrderLine};
use haplak::auth::User;
use haplak::db::{AgreedTime, Date, Database, Error, Freshness, Ref, Tx};
use haplak::mail::Mail;
use haplak::msg;
use haplak::view::{Lang, Money, TextTemplate};
use std::sync::Arc;

/// An order about to be placed: everything decided before its
/// transaction, which only checks and writes.
pub struct Placing {
    pub basket: String,
    pub customer: Ref<User>,
    /// The lines the customer was shown, and agreed to buy.
    pub lines: Vec<OrderLine>,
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
/// Places an order: the basket becomes the order, and the confirmation
/// email is queued, in one transaction. Refused if the basket is no
/// longer what the customer was shown.
pub async fn place(
    db: &Arc<Database>,
    placing: Placing,
) -> Result<Order, Error> {
    let placed = db
        .write_async(move |tx| {
            let now = lines_in(tx, &placing.basket)?; // <1>
            if now.is_empty() || now != placing.lines {
                let changed = msg!("app-checkout-changed");
                return Err(Error::Refused(changed)); // <2>
            }
            let order = tx.insert_serial(|id| Order {
                id, // <3>
                customer: Some(placing.customer),
                lines: now,
                total_pence: placing.total_pence,
                placed_at: AgreedTime::on_commit(), // <4>
                placed_on: placing.placed_on,
                payment: placing.payment.clone(),
                delivery: Some(placing.delivery.clone()),
            })?;
            tx.delete::<Basket, _>(&placing.basket)?; // <5>
            let text = placing.text.render(order.id, &placing.lang); // <6>
            placing.confirmation.text(&text).queue(tx)?; // <7>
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
        let mail = OrderMail { number: id.to_string(), ..self.clone() };
        mail.render_text(lang)
    }
}
// ANCHOR_END: mail

/// A basket's lines, at its products' prices now, as this node has them.
pub async fn lines_of(
    db: &Arc<Database>,
    basket: String,
) -> Result<Vec<OrderLine>, Error> {
    db.read_async(Freshness::Local, move |tx| lines_in(tx, &basket))
        .await
}

/// A basket's lines, read in a transaction (or a read).
fn lines_in(tx: &mut Tx, basket: &str) -> Result<Vec<OrderLine>, Error> {
    let Some(basket) = tx.get::<Basket, _>(basket)? else {
        return Ok(Vec::new());
    };
    let mut held = Vec::new();
    for line in &basket.lines {
        held.push((tx.follow(&line.product)?, line.quantity));
    }
    Ok(order_lines(&held))
}
