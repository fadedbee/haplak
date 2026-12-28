//! The admin's product form: a new product, or changes to one. It checks
//! each field as it's typed, and saves the product when the form is sent.

use super::unavailable;
use crate::App;
use crate::pure::models::{Product, ProductIndex};
use crate::pure::paths;
use crate::pure::product_form::ProductFields;
use haplak::db::Error;
use haplak::prelude::*;
use haplak::view::Form;

// ANCHOR: state
#[derive(haplak::Template)]
#[template("product_form.heex")]
pub struct ProductForm {
    /// The id of the product being changed, or `None` for a new one.
    editing: Option<u64>,
    form: Form,
}
// ANCHOR_END: state

#[haplak::async_trait]
impl LiveView<App> for ProductForm {
    // ANCHOR: mount
    async fn mount(
        ctx: &mut LiveContext<App>,
        params: &Params,
    ) -> Result<Self, Refusal> {
        let editing = params.get("id").map(|id| id.parse().unwrap_or(0));
        let form = match editing {
            None => Form::new(),
            Some(id) => ProductFields::form(&current(ctx, id).await?),
        };
        let title = match editing {
            None => msg!("app-form-new-title"),
            Some(_) => msg!("app-form-edit-title"),
        };
        ctx.set_title(ctx.t(&title));
        Ok(ProductForm { editing, form })
    }
    // ANCHOR_END: mount

    // ANCHOR: event
    async fn handle_event(
        &mut self,
        ctx: &mut LiveContext<App>,
        event: &str,
        params: &Params,
    ) {
        let submitted = event == "save";
        self.form.update(params, submitted); // <1>
        let form = &mut self.form;
        let fields = ProductFields::from_form(form, ctx.lang()); // <2>
        let code = self.form.trimmed("code").to_string();
        let code_ok = self.form.error("code").is_none();
        if code_ok && taken(ctx, code, self.editing).await {
            let taken = msg!("app-form-code-taken");
            self.form.set_error("code", taken); // <3>
            return;
        }
        if submitted && let Some(fields) = fields {
            self.save(ctx, fields).await; // <4>
        }
    }
    // ANCHOR_END: event

    fn render(&self, ctx: &LiveContext<App>) -> Rendered {
        Template::render(self, ctx.lang())
    }
}

impl ProductForm {
    // ANCHOR: save
    /// Writes the product, then shows its page; or says why it couldn't.
    async fn save(
        &mut self,
        ctx: &mut LiveContext<App>,
        fields: ProductFields,
    ) {
        let product = fields.product();
        let editing = self.editing;
        let written = ctx
            .state()
            .db
            .write_async(move |tx| {
                let product = product.clone();
                if let Some(id) = editing {
                    let found = tx.get::<Product, _>(&id)?;
                    let Some(now) = found else {
                        let missing = msg!("app-no-such-product");
                        return Err(Error::Refused(missing));
                    };
                    // The form can't change these: keep them as they are now.
                    let product = Product {
                        id, // <1>
                        stock: now.stock,
                        discontinued: now.discontinued,
                        picture: now.picture,
                        added_at: now.added_at,
                        ..product
                    };
                    tx.update(product.clone())?;
                    crate::search::index(tx, &product)?;
                    return Ok(id);
                }
                let new = |id| Product { id, ..product };
                let product = tx.insert_serial(new)?; // <2>
                crate::search::index(tx, &product)?;
                Ok(product.id)
            })
            .await;
        match written {
            Ok(id) => ctx.push_navigate(paths::product(id.value)), // <3>
            Err(Error::UniqueViolation { .. }) => {
                let taken = msg!("app-form-code-taken");
                self.form.set_error("code", taken); // <4>
            }
            Err(Error::Refused(why)) => self.form.set_problem(why),
            Err(_) => self.form.set_problem(msg!("app-not-changed")),
        }
    }
    // ANCHOR_END: save
}

/// The product being changed, as this node has it.
async fn current(
    ctx: &LiveContext<App>,
    id: u64,
) -> Result<Product, Refusal> {
    let read = ctx
        .state()
        .db
        .read_async(Freshness::Local, move |tx| tx.get::<Product, _>(&id));
    match read.await.map_err(unavailable)? {
        Some(product) => Ok(product),
        None => Err(Refusal::not_found(msg!("app-no-such-product"))),
    }
}

// ANCHOR: taken
/// Whether another product already has this code, as this node knows it.
async fn taken(
    ctx: &LiveContext<App>,
    code: String,
    editing: Option<u64>,
) -> bool {
    let read = ctx.state().db.read_async(Freshness::Local, move |tx| {
        let found = tx.get_by(ProductIndex::code, &code)?;
        Ok(found.is_some_and(|product| Some(product.id) != editing))
    });
    read.await.unwrap_or(false)
}
// ANCHOR_END: taken
