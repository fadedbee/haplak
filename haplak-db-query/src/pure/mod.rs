//! Everything here is pure: no IO, no clock.

#![deny(
    clippy::disallowed_macros,
    clippy::disallowed_methods,
    clippy::disallowed_types
)]

pub mod explain;
pub mod lexer;
pub mod parse;
pub mod plan;

use lexer::Span;
use std::fmt;

/// Why a query was refused, and where: the macro reports it at the token, and the console
/// underlines it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueryError {
    pub message: String,
    pub at: Span,
}

impl QueryError {
    pub fn new(message: impl Into<String>, at: Span) -> QueryError {
        QueryError { message: message.into(), at }
    }
}

impl fmt::Display for QueryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for QueryError {}
