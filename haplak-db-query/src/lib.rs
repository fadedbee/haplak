//! The query language of haplak-db: a small SQL-like language for reads, checked by the Rust
//! compiler in `query!` and run on JSON rows by the data console's `select`.
//!
//! This crate is pure (no IO, no clock): it turns text, or the tokens of a macro call, into a
//! [`Query`] ([`lex`], then [`parse`]), and a query and the models it names into a [`Plan`]
//! ([`plan`]): which key or index to read, and over which range, and what is left to filter,
//! sort and limit. [`explain`] gives a plan as text. The macro and the console share it, so
//! they mean the same by the same query.
//!
//! ```text
//! query      := [SELECT projection [INTO Type]] FROM Model [USE INDEX "(" index ")"] [join]*
//!               [WHERE expr] [ORDER BY order ("," order)*] [LIMIT count]
//! projection := "*" | field ("," field)* | COUNT "(" "*" ")"       (COUNT: the console only)
//! join       := JOIN Model ON field "=" field
//! order      := field [ASC | DESC]
//! expr       := expr OR expr | expr AND expr | NOT expr | "(" expr ")"
//!             | field cmp value | field BETWEEN value AND value
//!             | field IN "(" value ("," value)* ")" | field IN {rust_expr}
//!             | field LIKE "prefix%" | field IS [NOT] NULL | field          (a bool field)
//! cmp        := "=" | "!=" | "<" | "<=" | ">" | ">="
//! value      := literal | {rust_expr}
//! count      := number | {rust_expr}
//! field      := name | Model "." name
//! ```
//!
//! Keywords are in capitals (a model may be called `Order`, and a field `limit`), and strings
//! use double quotes. Where SQL and Rust differ, Rust wins: an `Option` compares as Rust
//! compares it (`None` below every `Some`, so `= NULL` is refused in favour of `IS NULL`),
//! strings compare by their bytes, `LIKE` takes only a prefix, and there is no `OFFSET`.

pub mod core;

pub use crate::core::explain::explain;
pub use crate::core::lexer::{lex, lex_with_holes, Span, Tok, TokKind};
pub use crate::core::parse::{parse, Agg, CmpOp, Count, Dialect, Expr, FieldRef, Item, Join, Literal, Name, OrderItem, Path, Projection, Query, Value};
pub use crate::core::plan::{plan, prefix_end, Access, Aggregate, FieldInfo, FieldKind, GroupItem, IndexInfo, IndexOn, JoinBy, JoinPlan, KeyRange, KeyRef, ModelInfo, OrderPlan, Plan, SumInfo, ViewInfo, Warning};
pub use crate::core::QueryError;
