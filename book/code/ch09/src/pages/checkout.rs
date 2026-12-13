//! Checking out: the basket, and the form for paying. Once the form is
//! right and sent, the page places the order.

use super::unavailable;
use crate::App;
use crate::core::basket::SESSION_KEY;
use crate::core::card;
use crate::core::checkout::{CheckoutFields, month_and_year, total};
use crate::core::paths;
use crate::models::OrderLine;
use crate::orders::{self, OrderMail, Placing};
use haplak::db::Error;
use haplak::mail::Mail;
use haplak::prelude::*;
use haplak::view::{Form, Message, Money};

// ANCHOR: state
#[derive(haplak::Template)]
#[template("checkout.heex")]
pub struct Checkout {
    /// The basket's lines, and their total, as this page shows them.
    lines: Vec<OrderLine>,
    total_pence: u64,
    form: Form,
}
// ANCHOR_END: state

#[haplak::async_trait]
impl LiveView<App> for Checkout {
    async fn mount(
        ctx: &mut LiveContext<App>,
        _: &Params,
    ) -> Result<Self, Refusal> {
        ctx.set_title(ctx.t(&msg!("app-checkout-title")));
        let basket = ctx.session().get(SESSION_KEY).cloned();
        let db = ctx.state().db.clone();
        let lines = match basket {
            Some(basket) => orders::lines_of(&db, basket).await,
            None => Ok(Vec::new()),
        };
        let lines = lines.map_err(unavailable)?;
        // The account's address, if they've given one, to start with.
        let user = ctx.state().auth.user(ctx.session()).await;
        let email = user.and_then(|u| u.email);
        let form = Form::with(&[("email", email.as_deref().unwrap_or(""))]);
        Ok(Checkout {
            total_pence: total(&lines),
            lines,
            form,
        })
    }

    async fn handle_event(
        &mut self,
        ctx: &mut LiveContext<App>,
        event: &str,
        params: &Params,
    ) {
        let submitted = event == "place";
        self.form.update(params, submitted);
        let form = &mut self.form;
        let fields = CheckoutFields::from_form(form, ctx.lang());
        if submitted
            && let Some(fields) = fields
            && let Err(problem) = self.place(ctx, fields).await
        {
            self.form.set_problem(problem);
        }
    }

    fn render(&self, ctx: &LiveContext<App>) -> Rendered {
        Template::render(self, ctx.lang())
    }
}

impl Checkout {
    fn total(&self) -> Money {
        Money::gbp(self.total_pence as i64)
    }

    // ANCHOR: place
    /// Places the order: the card checked, then the basket made the order
    /// and its confirmation queued, in one transaction. Then the order's
    /// page; or what stopped it.
    async fn place(
        &mut self,
        ctx: &mut LiveContext<App>,
        fields: CheckoutFields,
    ) -> Result<(), Message> {
        let app = ctx.state().clone();
        let not_placed = msg!("app-not-changed");
        let Some(customer) = app.auth.current(ctx.session()) else {
            ctx.redirect(haplak::auth::paths::login());
            return Ok(());
        };

        // What the page showed, and what the basket holds now.
        let basket = ctx.session().get(SESSION_KEY).cloned();
        let basket = basket.unwrap_or_default();
        let read = orders::lines_of(&app.db, basket.clone()).await;
        let lines = read.map_err(|_| not_placed.clone())?;
        if lines.is_empty() || total(&lines) != self.total_pence {
            self.total_pence = total(&lines);
            self.lines = lines; // <1>
            return Err(msg!("app-checkout-changed"));
        }

        // The card, before the transaction: it's a call to the outside
        // world.
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64); // <2>
        let today = month_and_year(now_ms);
        let shown = self.total_pence;
        let paid =
            card::authorise(&fields.card, fields.expiry, today, shown);
        let approved = paid.map_err(|_| msg!("app-checkout-declined"))?;

        // The confirmation, made before the transaction, so a retry queues
        // the same email; its text names the order's number, so it's
        // rendered in the transaction, from these.
        let lang = ctx.lang();
        let listed: Vec<String> = lines
            .iter()
            .map(|l| {
                let price = Money::gbp(l.price_pence as i64);
                let line = msg!(
                    "app-basket-line",
                    quantity = l.quantity,
                    name = l.name.as_str(),
                    price = price
                );
                lang.t(&line)
            })
            .collect();
        let text = OrderMail {
            name: customer.display_name.clone(),
            number: String::new(),
            lines: listed.join("\n"),
            total: Money::gbp(shown as i64),
        };
        let subject = msg!("app-mail-order-subject", shop = crate::NAME);
        let mail = Mail::new(&fields.email, &lang.t(&subject), "")
            .map(|m| m.about(&customer.mail_tag()))
            .map_err(|_| not_placed.clone())?;

        let placing = Placing {
            basket,
            customer: Ref::of(&customer),
            lines,
            total_pence: shown,
            payment: approved.reference,
            placed_ms: now_ms,
            confirmation: mail,
            text,
            lang: lang.clone(),
        };
        match orders::place(&app.db, placing).await {
            Ok(order) => {
                ctx.push_navigate(paths::order(order.id)); // <3>
                Ok(())
            }
            Err(Error::Refused(_)) => Err(msg!("app-checkout-changed")),
            Err(Error::OutcomeUnknown { .. }) => {
                Err(msg!("app-checkout-unknown"))
            }
            Err(_) => Err(not_placed),
        }
    }
    // ANCHOR_END: place
}

