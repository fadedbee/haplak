//! An app that depends on haplak alone (and serde, for its models' derives), using every
//! macro the framework has. It compiles only if each macro finds its crate through
//! `::haplak`, since there is no `haplak-view` or `haplak_db` crate in scope here.

use haplak::view::{Assets, Catalogue, Form, Lang, Message};
use serde::{Deserialize, Serialize};
use std::sync::LazyLock;

/// The app's messages (keys `test-*`).
pub const CATALOGUE: Catalogue = haplak::catalogue!();

/// The stylesheet, embedded.
pub static ASSETS: LazyLock<Assets> = LazyLock::new(|| haplak::assets!());

/// The stylesheet's address, with its content hash.
pub fn stylesheet() -> &'static str {
    haplak::asset!("app.css")
}

pub mod paths {
    haplak::routes! {
        home = "/",
        product = "/products/{code}",
    }
}

/// A model, through `#[haplak::model]`.
#[haplak::model(table_id = 1, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Product {
    #[primary_key]
    pub code: String,
    #[index(unique)]
    pub name: String,
    pub price_pence: u64,
}

/// A page, through `#[derive(haplak::Template)]`.
#[derive(haplak::Template)]
#[template("product.heex")]
pub struct ProductPage {
    pub name: String,
    pub count: u64,
}

/// Plain text, through `#[derive(haplak::TextTemplate)]`.
#[derive(haplak::TextTemplate)]
#[text_template("product.txt")]
pub struct ProductText<'a> {
    pub name: &'a str,
}

fn check_name(s: &str) -> Result<(), Message> {
    if s.trim().is_empty() { Err(haplak::msg!("test-name-missing")) } else { Ok(()) }
}

/// A form, through `#[derive(haplak::FormData)]`.
#[derive(haplak::FormData, Debug, PartialEq)]
pub struct NewProduct {
    #[form(check = check_name)]
    pub name: String,
}

/// Reads a form, for the tests.
pub fn read_form(form: &mut Form) -> Option<NewProduct> {
    NewProduct::from_form(form, &Lang::default())
}
