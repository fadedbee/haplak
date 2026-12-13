//! The admin's product form: a new product, or changes to one. It checks
//! each field as it's typed, and saves the product when the form is sent.

use super::unavailable;
use crate::App;
use crate::core::paths;
use crate::core::product_form::ProductFields;
use crate::core::stock;
use crate::models::Product;
use haplak::db::Error;
use haplak::prelude::*;
use haplak::view::Form;

// ANCHOR: state
#[derive(haplak::Template)]
#[template("product_form.heex")]
pub struct ProductForm {
    /// The code of the product being changed, or `None` for a new one.
    editing: Option<String>,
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
        let editing = params.get("code").map(str::to_string);
        let form = match &editing {
            None => Form::new(),
            Some(code) => ProductFields::form(&current(ctx, code).await?),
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
        if self.editing.is_none() && code_ok && taken(ctx, code).await {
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
        let mut product = fields.product();
        if let Some(code) = &self.editing {
            product.code = code.clone(); // <1>
        }
        let code = product.code.clone();
        let new = self.editing.is_none();
        if new {
            product.added_ms = crate::clock::now_ms();
        }
        let written = ctx
            .state()
            .db
            .write_async(move |tx| {
                if new {
                    tx.insert(product.clone())?; // <2>
                    return crate::search::index(tx, &product);
                }
                // The form doesn't hold the picture, when the product was
                // added, or whether it's discontinued: keep them.
                let mut product = product.clone();
                if let Some(current) =
                    tx.get::<Product, _>(&product.code)?
                {
                    product.picture = current.picture.clone();
                    product.added_ms = current.added_ms;
                    stock::keep_discontinued(&mut product, &current)
                        .map_err(Error::Refused)?;
                }
                let old = tx.update(product.clone())?;
                crate::search::reindex(tx, &old, &product)
            })
            .await;
        match written {
            Ok(_) => ctx.push_navigate(paths::product(&code)), // <3>
            Err(Error::AlreadyExists { .. }) => {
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
    code: &str,
) -> Result<Product, Refusal> {
    let code = code.to_string();
    let read = ctx.state().db.read_async(Freshness::Local, move |tx| {
        tx.get::<Product, _>(&code)
    });
    match read.await.map_err(unavailable)? {
        Some(product) => Ok(product),
        None => Err(Refusal::not_found(msg!("app-no-such-product"))),
    }
}

// ANCHOR: taken
/// Whether a product already has this code, as this node knows it.
async fn taken(ctx: &LiveContext<App>, code: String) -> bool {
    let read = ctx.state().db.read_async(Freshness::Local, move |tx| {
        Ok(tx.get::<Product, _>(&code)?.is_some())
    });
    read.await.unwrap_or(false)
}
// ANCHOR_END: taken
