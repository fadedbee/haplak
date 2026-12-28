//! [`Message`] and its arguments.

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::fmt;

/// A key in the catalogues, and its arguments by name.  Build one with
/// haplak-view's `msg!` (which checks the key exists in every locale), or
/// with [`Message::new`] and [`Message::arg`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    pub key: Cow<'static, str>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<(Cow<'static, str>, Arg)>,
}

/// A message's argument.  Numbers, amounts and times stay values, so each
/// is formatted in the viewer's locale (and time zone).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Arg {
    Text(String),
    /// A count or other whole number: it chooses plural forms.
    Int(i64),
    Money(Money),
    Time(Timestamp),
    /// The date of an instant, in the viewer's time zone.
    Date(Timestamp),
    /// Another message, translated in the same locale (a reason, say).
    Message(Box<Message>),
}

/// An amount of money, in the currency's minor unit (pence): an `i128`, so that any whole
/// number of pence a program keeps fits, and any total of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Money {
    pub minor: i128,
    pub currency: Currency,
}

/// A whole number of a currency's minor unit, of any integer type: what [`Money::gbp`] takes.
pub trait MinorUnits {
    /// As an `i128`: exactly, but for a `u128` past `i128::MAX` (1.7 × 10^38), which is
    /// `i128::MAX`.
    fn minor_units(self) -> i128;
}

macro_rules! minor_units {
    ($($t:ty),*) => {$(
        impl MinorUnits for $t {
            fn minor_units(self) -> i128 {
                i128::from(self)
            }
        }
    )*};
}
minor_units!(u8, u16, u32, u64, i8, i16, i32, i64, i128);

impl MinorUnits for u128 {
    fn minor_units(self) -> i128 {
        i128::try_from(self).unwrap_or(i128::MAX)
    }
}

impl MinorUnits for usize {
    fn minor_units(self) -> i128 {
        (self as u128).minor_units()
    }
}

impl MinorUnits for isize {
    fn minor_units(self) -> i128 {
        self as i128
    }
}

/// An ISO 4217 currency, by its code, with two minor digits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Currency(pub [u8; 3]);

impl Currency {
    pub const GBP: Currency = Currency(*b"GBP");

    pub fn code(&self) -> &str {
        std::str::from_utf8(&self.0).unwrap_or("XXX")
    }
}

impl Money {
    /// An amount in pounds sterling, in pence of any integer type: `Money::gbp(price_pence)`
    /// for a `u64`, or `Money::gbp(total)` for a sum's `u128` total.
    pub fn gbp(pence: impl MinorUnits) -> Money {
        Money { minor: pence.minor_units(), currency: Currency::GBP }
    }
}

impl Message {
    pub fn new(key: impl Into<Cow<'static, str>>) -> Message {
        Message { key: key.into(), args: Vec::new() }
    }

    /// Adds an argument.
    pub fn arg(mut self, name: impl Into<Cow<'static, str>>, value: impl Into<Arg>) -> Message {
        self.args.push((name.into(), value.into()));
        self
    }

    /// The argument called `name`.
    pub fn get(&self, name: &str) -> Option<&Arg> {
        self.args.iter().find(|(n, _)| n == name).map(|(_, a)| a)
    }
}

/// For logs and command lines without catalogues: the key, then each
/// argument (`overdrawn(account=00000001, by=GBP 50.01)`).
impl fmt::Display for Message {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.key)?;
        if !self.args.is_empty() {
            f.write_str("(")?;
            for (i, (n, a)) in self.args.iter().enumerate() {
                if i > 0 {
                    f.write_str(", ")?;
                }
                write!(f, "{n}={a}")?;
            }
            f.write_str(")")?;
        }
        Ok(())
    }
}

impl fmt::Display for Arg {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Arg::Text(t) => f.write_str(t),
            Arg::Int(n) => write!(f, "{n}"),
            Arg::Money(m) => write!(f, "{m}"),
            Arg::Time(t) => write!(f, "{t}"),
            Arg::Date(t) => write!(f, "{}", t.strftime("%Y-%m-%d")),
            Arg::Message(m) => write!(f, "{m}"),
        }
    }
}

impl fmt::Display for Money {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let sign = if self.minor < 0 { "-" } else { "" };
        let abs = self.minor.unsigned_abs();
        write!(f, "{} {sign}{}.{:02}", self.currency.code(), abs / 100, abs % 100)
    }
}

impl From<&str> for Arg {
    fn from(s: &str) -> Arg {
        Arg::Text(s.to_string())
    }
}

impl From<String> for Arg {
    fn from(s: String) -> Arg {
        Arg::Text(s)
    }
}

impl From<&String> for Arg {
    fn from(s: &String) -> Arg {
        Arg::Text(s.clone())
    }
}

macro_rules! int_arg {
    ($($t:ty),*) => {$(
        impl From<$t> for Arg {
            fn from(n: $t) -> Arg {
                // Beyond an `i64`, its digits: right, if without the locale's grouping.
                i64::try_from(n).map_or_else(|_| Arg::Text(n.to_string()), Arg::Int)
            }
        }
        impl From<&$t> for Arg {
            fn from(n: &$t) -> Arg {
                Arg::from(*n)
            }
        }
    )*};
}
int_arg!(i8, i16, i32, i64, u8, u16, u32, u64, u128, i128, usize, isize);

impl From<Money> for Arg {
    fn from(m: Money) -> Arg {
        Arg::Money(m)
    }
}

impl From<&Money> for Arg {
    fn from(m: &Money) -> Arg {
        Arg::Money(*m)
    }
}

impl From<Timestamp> for Arg {
    fn from(t: Timestamp) -> Arg {
        Arg::Time(t)
    }
}

impl From<&Timestamp> for Arg {
    fn from(t: &Timestamp) -> Arg {
        Arg::Time(*t)
    }
}

impl From<Message> for Arg {
    fn from(m: Message) -> Arg {
        Arg::Message(Box::new(m))
    }
}

impl From<&Message> for Arg {
    fn from(m: &Message) -> Arg {
        Arg::Message(Box::new(m.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_carry_typed_arguments_and_round_trip() {
        let m = Message::new("overdrawn").arg("account", "00000001").arg("by", Money::gbp(-5001)).arg("count", 3u64).arg("why", Message::new("frozen"));
        assert_eq!(m.get("count"), Some(&Arg::Int(3)));
        assert_eq!(m.to_string(), "overdrawn(account=00000001, by=GBP -50.01, count=3, why=frozen)");
        let json = serde_json::to_string(&m).unwrap();
        assert_eq!(serde_json::from_str::<Message>(&json).unwrap(), m);
        assert_eq!(serde_json::to_string(&Message::new("done")).unwrap(), r#"{"key":"done"}"#);
    }

    #[test]
    fn whole_numbers_of_any_size_are_right() {
        assert_eq!(Arg::from(7u128), Arg::Int(7));
        assert_eq!(Arg::from(i64::MIN), Arg::Int(i64::MIN));
        assert_eq!(Arg::from(u64::MAX), Arg::Text("18446744073709551615".into()));
        assert_eq!(Arg::from(&u128::MAX), Arg::Text("340282366920938463463374607431768211455".into()));
        assert_eq!(Arg::from(i128::MIN), Arg::Text("-170141183460469231731687303715884105728".into()));
    }

    #[test]
    fn money_takes_pence_of_any_integer_type() {
        assert_eq!(Money::gbp(250u64), Money::gbp(250i32));
        assert_eq!(Money::gbp(u64::MAX).minor, i128::from(u64::MAX));
        assert_eq!(Money::gbp(-5i8).minor, -5);
        assert_eq!(Money::gbp(u128::MAX).minor, i128::MAX, "as far as it goes");
        assert_eq!(Money::gbp(i128::MIN).minor, i128::MIN);
    }
}
