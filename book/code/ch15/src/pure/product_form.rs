//! The product form: what it asks for, and the rules each field must
//! follow, checked as the admin types and again when the form is sent.

use crate::pure::models::Product;
use haplak::db::AgreedTime;
use haplak::msg;
use haplak::view::{Form, Message};

// ANCHOR: fields
/// What the product form asks for.
#[derive(haplak::FormData, Debug, PartialEq)]
pub struct ProductFields {
    #[form(check = check_code)] // <1>
    pub code: String,
    #[form(check = check_name)]
    pub name: String,
    #[form(parse = parse_price)] // <2>
    pub price: u64,
    #[form(parse = parse_stock)]
    pub stock: u32,
    pub description: String, // <3>
}
// ANCHOR_END: fields

impl ProductFields {
    /// The product these fields describe, without its id, which the form
    /// doesn't hold.
    pub fn product(self) -> Product {
        Product {
            id: 0,
            code: self.code,
            name: self.name,
            price_pence: self.price,
            stock: self.stock,
            description: self.description,
            picture: None,
            added_at: Some(AgreedTime::on_commit()),
            discontinued: false,
        }
    }

    /// A form filled in with a product, for changing it.
    /// (The page doesn't show its stock, and saving doesn't change it.)
    pub fn form(product: &Product) -> Form {
        Form::with(&[
            ("code", &product.code),
            ("name", &product.name),
            ("price", &price_text(product.price_pence)),
            ("stock", &product.stock.to_string()),
            ("description", &product.description),
        ])
    }
}

// ANCHOR: checks
/// A code: 3 to 40 lower-case letters, digits and hyphens, to fit on the
/// product's label.
pub fn check_code(code: &str) -> Result<(), Message> {
    let allowed =
        |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
    if (3..=40).contains(&code.len()) && code.chars().all(allowed) {
        Ok(())
    } else {
        Err(msg!("app-form-code-bad"))
    }
}

/// A name: given, and not too long for the catalogue.
pub fn check_name(name: &str) -> Result<(), Message> {
    match name.chars().count() {
        0 => Err(msg!("app-form-name-missing")),
        1..=80 => Ok(()),
        _ => Err(msg!("app-form-name-long")),
    }
}

/// A price in pounds, as typed (`24`, `24.5` or `24.50`), in pence.
pub fn parse_price(text: &str) -> Result<u64, Message> {
    let text = text.trim().trim_start_matches('£');
    let (pounds, pence) = text.split_once('.').unwrap_or((text, ""));
    let digits = |s: &str| s.chars().all(|c| c.is_ascii_digit());
    if pounds.is_empty()
        || !digits(pounds)
        || !digits(pence)
        || pence.len() > 2
    {
        return Err(msg!("app-form-price-bad"));
    }
    let pounds: u64 =
        pounds.parse().map_err(|_| msg!("app-form-price-bad"))?;
    let pence: u64 = format!("{pence:0<2}").parse().unwrap_or(0);
    match pounds.checked_mul(100).and_then(|p| p.checked_add(pence)) {
        Some(0) => Err(msg!("app-form-price-zero")),
        Some(total) => Ok(total),
        None => Err(msg!("app-form-price-bad")),
    }
}
// ANCHOR_END: checks

/// How many are in stock: a whole number, none or more.
pub fn parse_stock(text: &str) -> Result<u32, Message> {
    text.trim().parse().map_err(|_| msg!("app-form-stock-bad"))
}

/// A price as the form shows it: `24.00`.
pub fn price_text(pence: u64) -> String {
    format!("{}.{:02}", pence / 100, pence % 100)
}

// ANCHOR: tests
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prices_are_read_in_pounds() {
        assert_eq!(parse_price("24"), Ok(2400));
        assert_eq!(parse_price("24.5"), Ok(2450));
        assert_eq!(parse_price(" £9.05 "), Ok(905));
        for bad in ["", "lots", "24.505", "-3", "24,50", "0.00"] {
            assert!(parse_price(bad).is_err(), "{bad:?}");
        }
        assert_eq!(price_text(905), "9.05");
    }

    #[test]
    fn codes_fit_a_label() {
        assert!(check_code("brown-betty-4").is_ok());
        for bad in ["bb", "Brown-Betty", "brown betty", "tea/pot"] {
            assert!(check_code(bad).is_err(), "{bad:?}");
        }
    }
}
// ANCHOR_END: tests
