//! What sums add up: [`Amount`], a whole number that holds any value of a summed field and any
//! total (from `i128::MIN` to `u128::MAX`, and more, so a change to a total can't overflow), and
//! [`IntType`], the type of a summed field, which gives its total's type.

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;
use std::ops::{Add, AddAssign, Neg, Sub, SubAssign};
use std::str::FromStr;

/// A whole number of 192 bits (two's complement: `hi` times 2^128, plus `lo`), which is more
/// than any sum's values or totals need.
#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Amount {
    hi: i64,
    lo: u128,
}

impl Amount {
    pub const ZERO: Amount = Amount { hi: 0, lo: 0 };

    /// `self` plus `other`.
    pub fn plus(self, other: Amount) -> Amount {
        let (lo, carry) = self.lo.overflowing_add(other.lo);
        Amount { hi: self.hi + other.hi + i64::from(carry), lo }
    }

    /// `self` minus `other`.
    pub fn minus(self, other: Amount) -> Amount {
        self.plus(other.negated())
    }

    pub fn negated(self) -> Amount {
        let lo = (!self.lo).wrapping_add(1);
        Amount { hi: !self.hi + i64::from(lo == 0), lo }
    }

    /// `self` added up `n` times.
    pub fn times(self, n: usize) -> Amount {
        (0..n).fold(Amount::ZERO, |t, _| t + self)
    }

    pub fn is_zero(self) -> bool {
        self == Amount::ZERO
    }

    /// The 24 bytes it is stored as: `hi`, then `lo`, big-endian.
    pub fn to_bytes(self) -> [u8; 24] {
        let mut out = [0; 24];
        out[..8].copy_from_slice(&self.hi.to_be_bytes());
        out[8..].copy_from_slice(&self.lo.to_be_bytes());
        out
    }

    /// The amount 24 bytes from [`to_bytes`](Self::to_bytes) are, if they are 24.
    pub fn from_bytes(b: &[u8]) -> Option<Amount> {
        let b: &[u8; 24] = b.try_into().ok()?;
        Some(Amount { hi: i64::from_be_bytes(b[..8].try_into().ok()?), lo: u128::from_be_bytes(b[8..].try_into().ok()?) })
    }
}

impl Add for Amount {
    type Output = Amount;
    fn add(self, other: Amount) -> Amount {
        self.plus(other)
    }
}

impl Sub for Amount {
    type Output = Amount;
    fn sub(self, other: Amount) -> Amount {
        self.minus(other)
    }
}

impl Neg for Amount {
    type Output = Amount;
    fn neg(self) -> Amount {
        self.negated()
    }
}

impl AddAssign for Amount {
    fn add_assign(&mut self, other: Amount) {
        *self = *self + other;
    }
}

impl SubAssign for Amount {
    fn sub_assign(&mut self, other: Amount) {
        *self = *self - other;
    }
}

impl std::iter::Sum for Amount {
    fn sum<I: Iterator<Item = Amount>>(i: I) -> Amount {
        i.fold(Amount::ZERO, Add::add)
    }
}

impl<'a> std::iter::Sum<&'a Amount> for Amount {
    fn sum<I: Iterator<Item = &'a Amount>>(i: I) -> Amount {
        i.copied().sum()
    }
}

impl From<u128> for Amount {
    fn from(v: u128) -> Amount {
        Amount { hi: 0, lo: v }
    }
}

impl From<i128> for Amount {
    fn from(v: i128) -> Amount {
        Amount { hi: if v < 0 { -1 } else { 0 }, lo: v as u128 }
    }
}

macro_rules! via {
    ($wide:ty: $($t:ty),*) => {$(
        impl From<$t> for Amount {
            fn from(v: $t) -> Amount {
                Amount::from(<$wide>::from(v))
            }
        }

        impl TryFrom<Amount> for $t {
            type Error = Amount;
            fn try_from(a: Amount) -> Result<$t, Amount> {
                <$wide>::try_from(a).ok().and_then(|v| <$t>::try_from(v).ok()).ok_or(a)
            }
        }
    )*};
}
via!(u128: u8, u16, u32, u64);
via!(i128: i8, i16, i32, i64);

impl TryFrom<Amount> for u128 {
    type Error = Amount;
    fn try_from(a: Amount) -> Result<u128, Amount> {
        if a.hi == 0 { Ok(a.lo) } else { Err(a) }
    }
}

impl TryFrom<Amount> for i128 {
    type Error = Amount;
    fn try_from(a: Amount) -> Result<i128, Amount> {
        let v = a.lo as i128;
        if (a.hi == 0 && v >= 0) || (a.hi == -1 && v < 0) { Ok(v) } else { Err(a) }
    }
}

impl fmt::Display for Amount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Ok(v) = i128::try_from(*self) {
            write!(f, "{v}")
        } else if let Ok(v) = u128::try_from(*self) {
            write!(f, "{v}")
        } else if let Ok(v) = u128::try_from(self.negated()) {
            write!(f, "-{v}")
        } else {
            // Further than any sum goes.
            write!(f, "{} * 2^128 + {}", self.hi, self.lo)
        }
    }
}

impl fmt::Debug for Amount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

impl FromStr for Amount {
    type Err = String;
    fn from_str(s: &str) -> Result<Amount, String> {
        s.parse::<i128>().map(Amount::from).or_else(|_| s.parse::<u128>().map(Amount::from)).map_err(|_| format!("{s:?} isn't a whole number from i128::MIN to u128::MAX"))
    }
}

/// Written as a string of digits, as JSON's numbers can't be trusted past 2^53.
impl Serialize for Amount {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Amount {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Amount, D::Error> {
        String::deserialize(d)?.parse().map_err(serde::de::Error::custom)
    }
}

/// The type of a field a sum adds up (or of what a function makes of a row: an `i64`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum IntType {
    U8,
    U16,
    U32,
    U64,
    U128,
    I8,
    I16,
    I32,
    I64,
    I128,
}

impl IntType {
    /// The type of a total of these, of the same signedness: 64 bits for 8 and 16, and 128 for
    /// 32 and 64. So at least 2^48 rows add up without overflowing, whatever their values: 2^48
    /// for 16 bits, 2^56 for 8, 2^64 for 64 and 2^96 for 32. (A 128 bit value's total is of its
    /// own type, which two rows could overflow, so `#[haplak_db::model]` refuses a sum of them.)
    pub fn total(self) -> IntType {
        use IntType::*;
        match self {
            U8 | U16 => U64,
            U32 | U64 | U128 => U128,
            I8 | I16 => I64,
            I32 | I64 | I128 => I128,
        }
    }

    /// Whether a value of this type can be `v`.
    pub fn holds(self, v: Amount) -> bool {
        use IntType::*;
        match self {
            U8 => u8::try_from(v).is_ok(),
            U16 => u16::try_from(v).is_ok(),
            U32 => u32::try_from(v).is_ok(),
            U64 => u64::try_from(v).is_ok(),
            U128 => u128::try_from(v).is_ok(),
            I8 => i8::try_from(v).is_ok(),
            I16 => i16::try_from(v).is_ok(),
            I32 => i32::try_from(v).is_ok(),
            I64 => i64::try_from(v).is_ok(),
            I128 => i128::try_from(v).is_ok(),
        }
    }

    /// Its name in Rust.
    pub fn name(self) -> &'static str {
        use IntType::*;
        match self {
            U8 => "u8",
            U16 => "u16",
            U32 => "u32",
            U64 => "u64",
            U128 => "u128",
            I8 => "i8",
            I16 => "i16",
            I32 => "i32",
            I64 => "i64",
            I128 => "i128",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn amounts_add_up_exactly_past_both_ends_of_i128_and_u128() {
        let (umax, imin) = (Amount::from(u128::MAX), Amount::from(i128::MIN));
        assert_eq!(u128::try_from(umax.plus(umax).minus(umax)), Ok(u128::MAX));
        assert_eq!(i128::try_from(imin.plus(imin).minus(imin)), Ok(i128::MIN));
        assert!(u128::try_from(umax.plus(Amount::from(1u8))).is_err());
        assert!(i128::try_from(imin.minus(Amount::from(1u8))).is_err());
        assert_eq!(umax.negated().negated(), umax);
        assert!(imin < Amount::ZERO && Amount::ZERO < umax && Amount::from(-1i8) < Amount::from(1u8));
        for a in [umax, imin, Amount::ZERO, Amount::from(-5i64), umax.plus(umax), imin.plus(imin)] {
            assert_eq!(Amount::from_bytes(&a.to_bytes()), Some(a));
            assert_eq!(a.minus(a), Amount::ZERO);
        }
        for a in [umax, imin, Amount::from(-5i64)] {
            assert_eq!(a.to_string().parse::<Amount>(), Ok(a));
            assert_eq!(serde_json::from_str::<Amount>(&serde_json::to_string(&a).unwrap()).unwrap(), a);
        }
        assert_eq!(imin.minus(Amount::from(1u8)).to_string(), "-170141183460469231731687303715884105729");
    }

    #[test]
    fn a_total_is_of_64_or_128_bits_and_the_same_signedness() {
        use IntType::*;
        let pairs = [(U8, U64), (U16, U64), (U32, U128), (U64, U128), (U128, U128), (I8, I64), (I16, I64), (I32, I128), (I64, I128), (I128, I128)];
        for (of, total) in pairs {
            assert_eq!(of.total(), total, "{}", of.name());
        }
        assert!(U8.holds(Amount::from(255u8)) && !U8.holds(Amount::from(256u16)) && !U8.holds(Amount::from(-1i8)));
        assert!(I8.holds(Amount::from(-128i8)) && !I8.holds(Amount::from(128u8)));
    }

    #[test]
    fn at_least_2_to_the_48_rows_add_up_without_overflowing() {
        use IntType::*;
        // Each type's furthest value from 0, and how many doublings of it its total holds.
        let furthest: [(IntType, Amount, u32); 8] = [
            (U8, u8::MAX.into(), 56),
            (U16, u16::MAX.into(), 48),
            (U32, u32::MAX.into(), 96),
            (U64, u64::MAX.into(), 64),
            (I8, i8::MIN.into(), 56),
            (I16, i16::MIN.into(), 48),
            (I32, i32::MIN.into(), 96),
            (I64, i64::MIN.into(), 64),
        ];
        for (of, v, doublings) in furthest {
            let rows = (0..doublings).fold(v, |t, _| t + t);
            assert!(doublings >= 48 && of.total().holds(rows), "{}: 2^{doublings} rows", of.name());
            assert!(!of.total().holds(rows + rows), "{}: no more than that is promised", of.name());
        }
    }
}
