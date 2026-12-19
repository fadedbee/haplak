//! MariaDB 10.11 or later: types and literals. Files set `NO_BACKSLASH_ESCAPES`, so a string
//! literal escapes only its quotes.
//!
//! Pure: no IO, clocks or threads.

use super::{hex, time_text, MARIADB_KEY_CHARS};
use crate::core::columns::{Cell, Kind};

pub fn column_type(kind: &Kind, keyed: bool) -> String {
    match kind {
        Kind::Bool => "BOOLEAN".into(),
        Kind::Int { bytes, signed } => {
            let t = match bytes {
                1 => "TINYINT",
                2 => "SMALLINT",
                4 => "INT",
                _ => "BIGINT",
            };
            if *signed { t.into() } else { format!("{t} UNSIGNED") }
        }
        Kind::Big { .. } => "DECIMAL(39,0)".into(),
        Kind::F32 => "FLOAT".into(),
        Kind::F64 => "DOUBLE".into(),
        // A key's JSON is kept as text, so it can be indexed.
        Kind::Text | Kind::Json if keyed => format!("VARCHAR({MARIADB_KEY_CHARS})"),
        Kind::Text => "LONGTEXT".into(),
        Kind::Json => "JSON".into(),
        Kind::Bytes if keyed => "VARBINARY(3072)".into(),
        Kind::Bytes => "LONGBLOB".into(),
        Kind::Time => "DATETIME(6)".into(),
        Kind::Date => "DATE".into(),
        Kind::Commitment => "CHAR(64)".into(),
    }
}

fn string(s: &str, keyed: bool) -> Result<String, String> {
    if keyed && s.chars().count() > MARIADB_KEY_CHARS {
        return Err(format!("a key of {} characters is longer than MariaDB can index ({MARIADB_KEY_CHARS})", s.chars().count()));
    }
    if s.contains('\0') {
        return Ok(format!("_utf8mb4 X'{}'", hex(s.as_bytes())));
    }
    Ok(format!("'{}'", s.replace('\'', "''")))
}

pub fn literal(cell: &Cell, _kind: &Kind, keyed: bool) -> Result<String, String> {
    Ok(match cell {
        Cell::Null => "NULL".into(),
        Cell::Bool(b) => if *b { "TRUE" } else { "FALSE" }.into(),
        Cell::Int(i) => i.to_string(),
        Cell::UInt(u) => u.to_string(),
        Cell::Float(f) => format!("{f:?}"),
        Cell::Text(s) | Cell::Json(s) => string(s, keyed)?,
        Cell::Bytes(b) => format!("X'{}'", hex(b)),
        Cell::Time(t) => format!("'{}'", time_text(*t)),
        Cell::Date(d) => format!("'{d}'"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literals() {
        assert_eq!(literal(&Cell::Text("it's".into()), &Kind::Text, false).unwrap(), "'it''s'");
        assert_eq!(literal(&Cell::Text("back\\slash".into()), &Kind::Text, false).unwrap(), "'back\\slash'");
        assert_eq!(literal(&Cell::Text("a\0b".into()), &Kind::Text, false).unwrap(), "_utf8mb4 X'610062'");
        assert_eq!(literal(&Cell::Bytes(vec![1, 255]), &Kind::Bytes, false).unwrap(), "X'01ff'");
        assert!(literal(&Cell::Text("x".repeat(769)), &Kind::Text, true).is_err());
        assert_eq!(column_type(&Kind::Int { bytes: 8, signed: false }, false), "BIGINT UNSIGNED");
        assert_eq!(column_type(&Kind::Text, true), "VARCHAR(768)");
    }
}
