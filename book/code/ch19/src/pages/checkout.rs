//! Checking out: the basket, and the form for paying. Once the form is
//! right and sent, the page places the order.

use super::unavailable;
use crate::App;
use crate::orders::{self, OrderMail, Placing};
use crate::pure::basket::SESSION_KEY;
use crate::pure::card;
use crate::pure::checkout::{CheckoutFields, Item, total};
use crate::pure::paths;
use haplak::db::Error;
use haplak::mail::Mail;
use haplak::prelude::*;
use haplak::view::{Form, Message, Money};

// ANCHOR: state
#[derive(haplak::Template)]
#[template("checkout.heex")]
pub struct Checkout {
    /// What the basket holds, and its total, as this page shows them.
    items: Vec<Item>,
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
        let items = match basket {
            Some(basket) => orders::items_of(&db, basket).await,
            None => Ok(Vec::new()),
        };
        let items = items.map_err(unavailable)?;
        // The account's address, if they've given one, to start with.
        let user = ctx.state().auth.user(ctx.session()).await;
        let email = user.and_then(|u| u.email);
        let form = Form::with(&[("email", email.as_deref().unwrap_or(""))]);
        Ok(Checkout {
            total_pence: total(&items),
            items,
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
        Money::gbp(self.total_pence)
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
        let read = orders::items_of(&app.db, basket.clone()).await;
        let items = read.map_err(|_| not_placed.clone())?;
        if items.is_empty() || total(&items) != self.total_pence {
            self.total_pence = total(&items);
            self.items = items; // <1>
            return Err(msg!("app-checkout-changed"));
        }

        // The card, before the transaction: it's a call to the outside
        // world.
        let today = app.db.now().date(); // <2>
        let shown = self.total_pence;
        let paid =
            card::authorise(&fields.card, fields.expiry, today, shown);
        let approved = paid.map_err(|_| msg!("app-checkout-declined"))?;

        // The confirmation, made before the transaction, so a retry queues
        // the same email; its text names the order's number, so it's
        // rendered in the transaction, from these.
        let lang = ctx.lang();
        let listed: Vec<String> = items
            .iter()
            .map(|item| {
                let price = Money::gbp(item.price_pence);
                let line = msg!(
                    "app-basket-line",
                    quantity = item.quantity,
                    name = item.name.as_str(),
                    price = price
                );
                lang.t(&line)
            })
            .collect();
        let text = OrderMail {
            name: customer.display_name.clone(),
            number: String::new(),
            lines: listed.join("\n"),
            total: Money::gbp(shown),
        };
        let subject = msg!("app-mail-order-subject", shop = crate::NAME);
        let mail = Mail::new(&fields.email, &lang.t(&subject), "")
            .map(|m| m.about(&customer.mail_tag()))
            .map_err(|_| not_placed.clone())?;

        let placing = Placing {
            basket,
            customer: Ref::of(&customer),
            items,
            total_pence: shown,
            placed_on: today,
            payment: approved.reference,
            delivery: fields.address(),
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
