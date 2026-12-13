//! An admin's page for a product's picture: choose one, and save it.

use super::unavailable;
use crate::App;
use crate::core::paths;
use crate::core::picture::{Kind, LARGEST};
use crate::models::Product;
use haplak::prelude::*;
use haplak::view::{
    Message, TempFiles, TempUpload, UploadConfig, UploadRef,
};
use std::io::Read;

#[derive(haplak::Template)]
#[template("picture.heex")]
pub struct PicturePage {
    product: Product,
    picture: UploadRef,
    problem: Option<Message>,
}

#[haplak::async_trait]
impl LiveView<App> for PicturePage {
    // ANCHOR: mount
    async fn mount(
        ctx: &mut LiveContext<App>,
        params: &Params,
    ) -> Result<Self, Refusal> {
        let code = params.value("code").to_string();
        let read = ctx.state().db.read_async(Freshness::Local, move |tx| {
            tx.get::<Product, _>(&code)
        });
        let Some(product) = read.await.map_err(unavailable)? else {
            return Err(Refusal::not_found(msg!("app-no-such-product")));
        };
        ctx.set_title(ctx.t(&msg!("app-picture-title")));
        let config = UploadConfig {
            accept: vec![
                ".png".into(),
                ".jpg".into(),
                ".jpeg".into(),
                ".webp".into(),
            ],
            max_entries: 1,
            max_file_size: LARGEST, // <1>
            ..UploadConfig::default()
        };
        let picture =
            ctx.allow_upload("picture", config, TempFiles::default()); // <2>
        Ok(PicturePage {
            product,
            picture,
            problem: None,
        })
    }
    // ANCHOR_END: mount

    // ANCHOR: event
    async fn handle_event(
        &mut self,
        ctx: &mut LiveContext<App>,
        event: &str,
        _: &Params,
    ) {
        if event != "save" {
            return; // "check": the chosen file's preview and problems show
        }
        let files = ctx.consume_uploaded_entries("picture").await; // <1>
        for (_, file) in files {
            let Ok(file) = file.downcast::<TempUpload>() else {
                continue;
            };
            match self.store(ctx, *file).await {
                Ok(product) => {
                    self.product = product;
                    self.problem = None;
                    ctx.put_flash("info", msg!("app-picture-saved"));
                }
                Err(problem) => self.problem = Some(problem),
            }
        }
    }
    // ANCHOR_END: event

    fn render(&self, ctx: &LiveContext<App>) -> Rendered {
        Template::render(self, ctx.lang())
    }
}

impl PicturePage {
    // ANCHOR: store
    /// Checks an uploaded file is a picture, sends it to a quorum of the
    /// nodes, then names it in the product's row.
    async fn store(
        &self,
        ctx: &LiveContext<App>,
        file: TempUpload,
    ) -> Result<Product, Message> {
        let mut first = [0u8; 16];
        let mut opened = std::fs::File::open(&file.path).map_err(failed)?;
        let read = opened.read(&mut first).map_err(failed)?;
        if Kind::of(&first[..read]).is_none() {
            return Err(msg!("app-picture-not-one")); // <1>
        }
        let db = ctx.state().db.clone();
        let opened = std::fs::File::open(&file.path).map_err(failed)?;
        let uploaded = db.upload_async(opened).await.map_err(failed)?; // <2>
        let code = self.product.code.clone();
        let saved = db
            .write_async(move |tx| {
                let found = tx.get::<Product, _>(&code)?;
                let Some(mut product) = found else {
                    let missing = msg!("app-no-such-product");
                    return Err(haplak::db::Error::Refused(missing));
                };
                product.picture = Some(uploaded.clone()); // <3>
                tx.update(product.clone())?;
                Ok(product)
            })
            .await;
        drop(file); // the temporary file, no longer needed
        saved.map(|committed| committed.value).map_err(failed)
    }
    // ANCHOR_END: store
}

/// The page's message for a failure it can't do anything about.
fn failed<E>(_: E) -> Message {
    msg!("app-not-changed")
}
