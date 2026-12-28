//! Checking a card, without charging it: a stand-in for a payment
//! provider, so the shop runs and is tested without an account with one.
//!
//! A real provider is called over the network, which a transaction's
//! closure must never do (it may run more than once). So the shop calls
//! it before the order's transaction, to authorise the amount, and would
//! capture the payment once the order has committed, or void it if the
//! order is refused.

use haplak::db::Date;

// ANCHOR: authorise
/// A card the stand-in always declines, as a provider's test cards do.
pub const DECLINED: &str = "4000000000000002";

/// An approved payment: the provider's reference for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Approved {
    pub reference: String,
}

/// A declined payment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Declined;

/// Approves `pence` on a card, unless it has expired by `today` or is the
/// declined test card. The card's number has already passed its check
/// digit (`checkout::parse_card`).
pub fn authorise(
    number: &str,
    expiry: (u32, u32),
    today: Date,
    pence: u64,
) -> Result<Approved, Declined> {
    let (month, year) = expiry;
    let this_month = (today.year().into(), today.month().into());
    let expired = (year, month) < this_month;
    if expired || number == DECLINED {
        return Err(Declined);
    }
    let last4 = &number[number.len() - 4..];
    Ok(Approved {
        reference: format!("stub-{last4}-{pence}"),
    })
}
// ANCHOR_END: authorise

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stand_in_declines_expired_and_test_cards() {
        let good = "4242424242424242";
        let today = Date::new(2026, 6, 30).unwrap();
        assert!(authorise(good, (12, 2030), today, 2400).is_ok());
        assert!(authorise(good, (6, 2026), today, 2400).is_ok());
        assert!(authorise(good, (5, 2026), today, 2400).is_err());
        assert!(authorise(DECLINED, (12, 2030), today, 2400).is_err());
    }
}
