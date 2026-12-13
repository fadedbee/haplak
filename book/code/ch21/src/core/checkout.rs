//! The checkout form, and the rules for an order.

use crate::models::{Address, OrderLine, Product};
use haplak::db::Ref;
use haplak::msg;
use haplak::view::Message;

// ANCHOR: fields
/// What the checkout form asks for.
#[derive(haplak::FormData, Debug, PartialEq)]
pub struct CheckoutFields {
    #[form(check = check_email)]
    pub email: String,
    #[form(parse = parse_card)]
    pub card: String,
    #[form(parse = parse_expiry)]
    pub expiry: (u32, u32),
    #[form(check = check_given)]
    pub name: String,
    #[form(check = check_given)]
    pub street: String,
    #[form(check = check_given)]
    pub town: String,
    #[form(check = check_given)]
    pub postcode: String,
}
// ANCHOR_END: fields

impl CheckoutFields {
    /// The delivery address these fields give.
    pub fn address(&self) -> Address {
        Address {
            name: self.name.clone(),
            street: self.street.clone(),
            town: self.town.clone(),
            postcode: self.postcode.clone(),
        }
    }
}

/// A part of an address: given, and not absurdly long.
pub fn check_given(text: &str) -> Result<(), Message> {
    match text.chars().count() {
        0 => Err(msg!("app-checkout-missing")),
        1..=100 => Ok(()),
        _ => Err(msg!("app-checkout-too-long")),
    }
}

/// An address an email can go to: something, `@`, and a domain with a
/// dot. (Only sending to it proves it works.)
pub fn check_email(email: &str) -> Result<(), Message> {
    let fine = email.len() <= 254
        && !email.contains(char::is_whitespace)
        && email.split_once('@').is_some_and(|(who, host)| {
            !who.is_empty() && host.contains('.')
        });
    if fine {
        Ok(())
    } else {
        Err(msg!("app-checkout-email-bad"))
    }
}

// ANCHOR: card
/// A card number, as typed (spaces and hyphens allowed), whose last digit
/// checks the others (Luhn's check): its digits.
pub fn parse_card(text: &str) -> Result<String, Message> {
    let digits: String =
        text.chars().filter(|c| !" -".contains(*c)).collect();
    let all_digits = digits.chars().all(|c| c.is_ascii_digit());
    if !(12..=19).contains(&digits.len()) || !all_digits || !luhn(&digits) {
        return Err(msg!("app-checkout-card-bad"));
    }
    Ok(digits)
}

/// Luhn's check: every second digit from the right doubled (less 9 if
/// that's over 9), and the sum a multiple of ten.
fn luhn(digits: &str) -> bool {
    let sum: u32 = digits
        .chars()
        .rev()
        .filter_map(|c| c.to_digit(10))
        .enumerate()
        .map(|(i, d)| match (i % 2, d * 2) {
            (0, _) => d,
            (_, doubled) if doubled > 9 => doubled - 9,
            (_, doubled) => doubled,
        })
        .sum();
    sum.is_multiple_of(10)
}
// ANCHOR_END: card

/// A card's expiry, typed `MM/YY`: its month and year.
pub fn parse_expiry(text: &str) -> Result<(u32, u32), Message> {
    let bad = || msg!("app-checkout-expiry-bad");
    let (month, year) = text.trim().split_once('/').ok_or_else(bad)?;
    let month: u32 = month.trim().parse().map_err(|_| bad())?;
    let year: u32 = year.trim().parse().map_err(|_| bad())?;
    if !(1..=12).contains(&month) || year > 99 {
        return Err(bad());
    }
    Ok((month, 2000 + year))
}

// ANCHOR: lines
/// An order's lines: a basket's products and quantities, at the products'
/// prices now.
pub fn order_lines(held: &[(Product, u32)]) -> Vec<OrderLine> {
    held.iter()
        .map(|(product, quantity)| OrderLine {
            product: Ref::of(product),
            name: product.name.clone(),
            quantity: *quantity,
            price_pence: product.price_pence,
        })
        .collect()
}

/// What the lines cost, in pence.
pub fn total(lines: &[OrderLine]) -> u64 {
    lines
        .iter()
        .map(|l| l.price_pence * u64::from(l.quantity))
        .sum()
}
// ANCHOR_END: lines

// ANCHOR: today
/// The month and year of a moment, in ms since 1970 (UTC), for checking a
/// card's expiry: the civil calendar from a count of days.
pub fn month_and_year(ms: u64) -> (u32, u32) {
    let days = (ms / 86_400_000) as i64 + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days.rem_euclid(146_097);
    let year_of_era = (day_of_era - day_of_era / 1460
        + day_of_era / 36_524
        - day_of_era / 146_096)
        / 365;
    let day_of_year = day_of_era
        - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let m = (5 * day_of_year + 2) / 153;
    let month = if m < 10 { m + 3 } else { m - 9 };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (month as u32, year as u32)
}
// ANCHOR_END: today

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cards_pass_their_check_digit() {
        assert_eq!(parse_card("4242 4242 4242 4242").unwrap().len(), 16);
        assert!(parse_card("4242 4242 4242 4241").is_err());
        assert!(parse_card("4000-0000-0000-0002").is_ok());
        assert!(parse_card("1234").is_err());
    }

    #[test]
    fn expiries_and_addresses() {
        assert_eq!(parse_expiry("09/29"), Ok((9, 2029)));
        assert!(parse_expiry("13/29").is_err());
        assert!(check_email("ann@example.com").is_ok());
        assert!(check_email("ann at example").is_err());
    }
}

#[cfg(test)]
mod calendar {
    use super::*;

    #[test]
    fn months_and_years_from_moments() {
        assert_eq!(month_and_year(0), (1, 1970));
        assert_eq!(month_and_year(1_796_574_878_219), (12, 2026));
        assert_eq!(month_and_year(951_782_400_000), (2, 2000)); // 29 Feb
    }
}
