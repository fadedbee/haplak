//! MariaDB 10.11 or later: types and literals. Files set `NO_BACKSLASH_ESCAPES`, so a string
//! literal escapes only its quotes.
//!
//! Pure: no IO, clocks or threads.

use super::{hex, time_text};
use crate::pure::columns::{Cell, Kind};

/// A column's type: `key`, the bytes it may hold if it is in a key (see `key_bytes`).
pub fn column_type(kind: &Kind, key: Option<usize>) -> String {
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
        Kind::Text | Kind::Json if let Some(bytes) = key => format!("VARCHAR({})", bytes / 4),
        Kind::Text => "LONGTEXT".into(),
        Kind::Json => "JSON".into(),
        Kind::Bytes if let Some(bytes) = key => format!("VARBINARY({bytes})"),
        Kind::Bytes => "LONGBLOB".into(),
        Kind::Time => "DATETIME(6)".into(),
        Kind::Date => "DATE".into(),
        Kind::Commitment => "CHAR(64)".into(),
    }
}

fn string(s: &str, key: Option<usize>) -> Result<String, String> {
    if let Some(bytes) = key
        && s.chars().count() > bytes / 4
    {
        return Err(format!("a key of {} characters is longer than MariaDB can index here ({})", s.chars().count(), bytes / 4));
    }
    if s.contains('\0') {
        return Ok(format!("_utf8mb4 X'{}'", hex(s.as_bytes())));
    }
    Ok(format!("'{}'", s.replace('\'', "''")))
}

/// A value as a literal: `key`, the bytes it may hold if it is in a key (see `key_bytes`).
pub fn literal(cell: &Cell, _kind: &Kind, key: Option<usize>) -> Result<String, String> {
    Ok(match cell {
        Cell::Null => "NULL".into(),
        Cell::Bool(b) => if *b { "TRUE" } else { "FALSE" }.into(),
        Cell::Int(i) => i.to_string(),
        Cell::UInt(u) => u.to_string(),
        Cell::Float(f) => format!("{f:?}"),
        Cell::Text(s) | Cell::Json(s) => string(s, key)?,
        Cell::Bytes(b) if key.is_some_and(|bytes| b.len() > bytes) => {
            return Err(format!("a key of {} bytes is longer than MariaDB can index here ({})", b.len(), key.unwrap_or(0)));
        }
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
        assert_eq!(literal(&Cell::Text("it's".into()), &Kind::Text, None).unwrap(), "'it''s'");
        assert_eq!(literal(&Cell::Text("back\\slash".into()), &Kind::Text, None).unwrap(), "'back\\slash'");
        assert_eq!(literal(&Cell::Text("a\0b".into()), &Kind::Text, None).unwrap(), "_utf8mb4 X'610062'");
        assert_eq!(literal(&Cell::Bytes(vec![1, 255]), &Kind::Bytes, None).unwrap(), "X'01ff'");
        assert!(literal(&Cell::Text("x".repeat(769)), &Kind::Text, Some(3072)).is_err());
        assert!(literal(&Cell::Text("x".repeat(385)), &Kind::Text, Some(1536)).is_err(), "one of two text columns in a key");
        assert!(literal(&Cell::Bytes(vec![0; 1537]), &Kind::Bytes, Some(1536)).is_err());
        assert_eq!(column_type(&Kind::Int { bytes: 8, signed: false }, None), "BIGINT UNSIGNED");
        assert_eq!(column_type(&Kind::Text, Some(3072)), "VARCHAR(768)");
        assert_eq!(column_type(&Kind::Text, Some(1536)), "VARCHAR(384)");
    }
}
