//! PostgreSQL 14 or later: types, literals, and `COPY ... FROM STDIN` rows (text format), as
//! `pg_dump` writes them. Loaded with `psql`.
//!
//! Pure: no IO, clocks or threads.

use super::{hex, time_text};
use crate::core::columns::{Cell, Kind, Table};

pub fn column_type(kind: &Kind, _keyed: bool) -> String {
    match kind {
        Kind::Bool => "BOOLEAN".into(),
        // No unsigned types: the next larger signed one.
        Kind::Int { bytes, signed } => match (bytes, signed) {
            (1 | 2, true) | (1, false) => "SMALLINT".into(),
            (4, true) | (2, false) => "INTEGER".into(),
            (8, true) | (4, false) => "BIGINT".into(),
            _ => "NUMERIC(20,0)".into(),
        },
        Kind::Big { .. } => "NUMERIC(39,0)".into(),
        Kind::F32 => "REAL".into(),
        Kind::F64 => "DOUBLE PRECISION".into(),
        Kind::Text => "TEXT".into(),
        Kind::Json => "JSONB".into(),
        Kind::Bytes => "BYTEA".into(),
        Kind::Time => "TIMESTAMPTZ".into(),
        Kind::Date => "DATE".into(),
        Kind::Commitment => "CHAR(64)".into(),
    }
}

fn no_nul(s: &str) -> Result<(), String> {
    if s.contains('\0') || s.contains("\\u0000") {
        return Err("PostgreSQL can't store a NUL character in text or JSON".into());
    }
    Ok(())
}

pub fn literal(cell: &Cell, kind: &Kind) -> Result<String, String> {
    Ok(match cell {
        Cell::Null => "NULL".into(),
        Cell::Bool(b) => if *b { "TRUE" } else { "FALSE" }.into(),
        Cell::Int(i) => i.to_string(),
        Cell::UInt(u) => u.to_string(),
        Cell::Float(f) => format!("{f:?}"),
        Cell::Text(s) => {
            no_nul(s)?;
            format!("'{}'", s.replace('\'', "''"))
        }
        Cell::Json(s) => {
            no_nul(s)?;
            if *kind == Kind::Json { format!("'{}'::jsonb", s.replace('\'', "''")) } else { format!("'{}'", s.replace('\'', "''")) }
        }
        Cell::Bytes(b) => format!("'\\x{}'::bytea", hex(b)),
        Cell::Time(t) => format!("'{}+00'", time_text(*t)),
        Cell::Date(d) => format!("'{d}'"),
    })
}

/// A value in `COPY`'s text format.
fn copy_value(cell: &Cell) -> Result<String, String> {
    let escape = |s: &str| s.replace('\\', "\\\\").replace('\t', "\\t").replace('\n', "\\n").replace('\r', "\\r");
    Ok(match cell {
        Cell::Null => "\\N".into(),
        Cell::Bool(b) => if *b { "t" } else { "f" }.into(),
        Cell::Int(i) => i.to_string(),
        Cell::UInt(u) => u.to_string(),
        Cell::Float(f) => format!("{f:?}"),
        Cell::Text(s) | Cell::Json(s) => {
            no_nul(s)?;
            escape(s)
        }
        Cell::Bytes(b) => format!("\\\\x{}", hex(b)),
        Cell::Time(t) => format!("{}+00", time_text(*t)),
        Cell::Date(d) => d.to_string(),
    })
}

pub fn copy_begin(t: &Table) -> String {
    let d = super::Dialect::Postgres;
    let cols: Vec<String> = t.columns.iter().map(|c| d.ident(&c.name)).collect();
    format!("COPY {} ({}) FROM STDIN;\n", d.ident(&t.name), cols.join(", "))
}

pub fn copy_row(t: &Table, cells: &[Cell]) -> Result<String, String> {
    let vals: Vec<String> = t.columns.iter().zip(cells).map(|(c, cell)| copy_value(cell).map_err(|e| format!("{}.{}: {e}", t.name, c.name))).collect::<Result<_, _>>()?;
    Ok(format!("{}\n", vals.join("\t")))
}

pub const COPY_END: &str = "\\.\n";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literals_and_copy_values() {
        assert_eq!(literal(&Cell::Text("it's".into()), &Kind::Text).unwrap(), "'it''s'");
        assert_eq!(literal(&Cell::Bytes(vec![1, 255]), &Kind::Bytes).unwrap(), "'\\x01ff'::bytea");
        assert!(literal(&Cell::Text("a\0b".into()), &Kind::Text).is_err());
        assert_eq!(copy_value(&Cell::Text("a\tb\\c\nd".into())).unwrap(), "a\\tb\\\\c\\nd");
        assert_eq!(copy_value(&Cell::Null).unwrap(), "\\N");
        assert_eq!(copy_value(&Cell::Bytes(vec![1])).unwrap(), "\\\\x01");
        assert_eq!(column_type(&Kind::Int { bytes: 8, signed: false }, false), "NUMERIC(20,0)");
        assert_eq!(column_type(&Kind::Int { bytes: 4, signed: false }, false), "BIGINT");
    }
}
