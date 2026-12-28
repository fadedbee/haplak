//! A translatable message: a key in a Fluent catalogue, and the arguments
//! its text takes.  Shared by haplak-db (a transaction's refusal,
//! `Error::Refused`) and haplak-view (form errors, flash, refusals), which
//! know nothing of each other, so that a check made in a transaction can be
//! shown on a page as it is.  It holds no text: haplak-view's `Lang` turns it
//! into a sentence in the viewer's language.
//!
//! All of it is in [`pure`]: no IO, clocks or state.

pub mod pure;

pub use crate::pure::message::{Arg, Currency, Message, MinorUnits, Money};
