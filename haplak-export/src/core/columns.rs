//! A model as a table: its columns, from the model's field description, and each row's
//! cells, from the JSON serde writes for it (the app's own type reads the stored row, so no
//! decoder for stored bytes is needed here).
//!
//! Pure: no IO, clocks or threads. Blobs are copied (for a backup) through [`Blobs`].

use super::timefmt::{self, Instant};
use haplak_db::core::schema::ModelDef;
use haplak_db::{FieldsDef, IndexInfo, TableId, Reference, Shape};
use serde_json::Value as J;

/// What a column holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    Bool,
    /// An integer of `bytes` bytes (1, 2, 4 or 8).
    Int { bytes: u8, signed: bool },
    /// `i128` or `u128`.
    Big { signed: bool },
    F32,
    F64,
    Text,
    Bytes,
    Time,
    /// A calendar date.
    Date,
    Json,
    /// A blob's commitment, 64 hex digits.
    Commitment,
}

/// Where a column's cells come from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum From {
    /// The field of this name, converted by its shape.
    Field(Shape),
    /// A blob field: its commitment (and, for a backup, its file is copied).
    Blob,
    /// `#[serde(flatten)]`: every key no other field claims, as JSON.
    Flatten,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Column {
    pub name: String,
    /// The field it reads.
    pub field: String,
    pub kind: Kind,
    pub nullable: bool,
    pub from: From,
    pub mariadb_type: Option<String>,
    pub postgres_type: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Index {
    /// The haplak-db index's name.
    pub name: String,
    /// The columns it is over: one, or several for an index over several fields.
    pub columns: Vec<String>,
    pub unique: bool,
    /// A checked reference (`#[reference(on_delete = ..)]`): a foreign key in SQL.
    pub references: Option<Reference>,
}

/// One model, as a table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Table {
    pub model: TableId,
    pub model_name: String,
    /// The SQL table's name: the model's name in snake case.
    pub name: String,
    pub version: u32,
    pub fingerprint: String,
    pub columns: Vec<Column>,
    /// The primary key's column, and its shape (to decode keys of removed rows).
    pub primary: String,
    pub primary_shape: Shape,
    /// A serial key (`#[primary_key(serial)]`): an identity column, with a counter.
    pub serial: bool,
    pub indexes: Vec<Index>,
}

/// `AuthSettings` to `auth_settings`.
pub fn snake_case(name: &str) -> String {
    let mut out = String::new();
    let chars: Vec<char> = name.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        if c.is_uppercase() {
            let prev_lower = i > 0 && (chars[i - 1].is_lowercase() || chars[i - 1].is_ascii_digit());
            let next_lower = chars.get(i + 1).is_some_and(|n| n.is_lowercase());
            if i > 0 && (prev_lower || (next_lower && chars[i - 1].is_uppercase())) && !out.ends_with('_') {
                out.push('_');
            }
            out.extend(c.to_lowercase());
        } else if c.is_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('_') {
            out.push('_');
        }
    }
    out
}

/// A column's kind, and whether it may be `NULL`, from a (non-blob) field's shape.
fn kind_of(shape: &Shape) -> (Kind, bool) {
    match shape {
        Shape::Bool => (Kind::Bool, false),
        Shape::I8 => (Kind::Int { bytes: 1, signed: true }, false),
        Shape::I16 => (Kind::Int { bytes: 2, signed: true }, false),
        Shape::I32 => (Kind::Int { bytes: 4, signed: true }, false),
        Shape::I64 => (Kind::Int { bytes: 8, signed: true }, false),
        Shape::U8 => (Kind::Int { bytes: 1, signed: false }, false),
        Shape::U16 => (Kind::Int { bytes: 2, signed: false }, false),
        Shape::U32 => (Kind::Int { bytes: 4, signed: false }, false),
        Shape::U64 => (Kind::Int { bytes: 8, signed: false }, false),
        Shape::I128 => (Kind::Big { signed: true }, false),
        Shape::U128 => (Kind::Big { signed: false }, false),
        Shape::F32 => (Kind::F32, false),
        Shape::F64 => (Kind::F64, false),
        Shape::Char | Shape::String => (Kind::Text, false),
        Shape::Seq(inner) if **inner == Shape::U8 => (Kind::Bytes, false),
        Shape::Time(_) => (Kind::Time, false),
        Shape::Date => (Kind::Date, false),
        // A reference is a column of its key's type (no `FOREIGN KEY`: nothing checks that it
        // resolves, so a snapshot could fail to load).
        Shape::Id { key, .. } => kind_of(key),
        Shape::Option(inner) => match kind_of(inner) {
            (_, true) => (Kind::Json, true), // Option<Option<T>>: Some(None) and None differ only in JSON
            (k, false) => (k, true),
        },
        // Sequences, maps, tuples, and anything undescribed.
        _ => (Kind::Json, true),
    }
}

/// Whether a field is a blob (or an optional one).
fn is_blob(shape: &Shape) -> bool {
    match shape {
        Shape::Blob => true,
        Shape::Option(inner) => is_blob(inner),
        _ => false,
    }
}

/// The table for a model: its current version's description and recorded definition. A
/// field marked `#[export(skip)]` is left out, but for a `backup`. Of `indexes`, those over
/// several fields become indexes of their columns (if all are there, and none is JSON); one
/// over what a function makes has no SQL to write it in, so it is left out.
pub fn table(model: TableId, fields: &FieldsDef, indexes_of: &[IndexInfo], def: &ModelDef, backup: bool) -> Result<Table, String> {
    let fingerprint = fields.fingerprint().ok_or_else(|| format!("{} has no field description (it isn't a #[haplak_db::model])", def.name))?;
    let primary = fields.primary().ok_or_else(|| format!("{} has no primary key field", def.name))?;
    let mut columns = Vec::new();
    let mut indexes = Vec::new();
    for f in fields.fields.iter().filter(|f| backup || !f.export_skip) {
        let col = |name: String, kind: Kind, nullable: bool, from: From| Column {
            name,
            field: f.name.clone(),
            kind,
            nullable,
            from,
            mariadb_type: f.mariadb_type.clone(),
            postgres_type: f.postgres_type.clone(),
        };
        if f.flatten {
            columns.push(col(f.name.clone(), Kind::Json, true, From::Flatten));
        } else if is_blob(&f.shape) {
            columns.push(col(f.name.clone(), Kind::Commitment, true, From::Blob));
        } else {
            let (kind, nullable) = kind_of(&f.shape);
            columns.push(col(f.name.clone(), kind, nullable && !f.primary, From::Field(f.shape.clone())));
        }
        if let Some(index) = &f.index {
            let (unique, references) = def.indexes.get(index).map_or((false, None), |i| (i.unique, i.references));
            indexes.push(Index { name: index.clone(), columns: vec![f.name.clone()], unique, references });
        }
    }
    for i in indexes_of.iter().filter(|i| i.by.is_none() && i.fields.len() > 1 && def.indexes.contains_key(&i.name)) {
        let plain = |f: &String| columns.iter().any(|c: &Column| c.name == *f && !matches!(c.kind, Kind::Json | Kind::Bytes));
        if i.fields.iter().all(plain) {
            indexes.push(Index { name: i.name.clone(), columns: i.fields.clone(), unique: i.unique, references: None });
        }
    }
    Ok(Table {
        model,
        model_name: def.name.clone(),
        name: snake_case(&def.name),
        version: def.version,
        fingerprint,
        columns,
        primary: primary.name.clone(),
        primary_shape: primary.shape.clone(),
        serial: primary.serial,
        indexes,
    })
}

/// One cell's value.
#[derive(Clone, Debug, PartialEq)]
pub enum Cell {
    Null,
    Bool(bool),
    Int(i128),
    UInt(u128),
    Float(f64),
    Text(String),
    Bytes(Vec<u8>),
    Time(Instant),
    Date(haplak_db::Date),
    /// JSON text, as serde_json writes it.
    Json(String),
}

/// The blobs rows name, as the exporting node holds them: copied beside a backup.
pub trait Blobs {
    /// Copies blob `c` (hex) beside the export, if it is a backup.
    fn copy(&mut self, c: &str) -> Result<(), String>;
}

/// A value of `shape`, as a cell.
pub fn cell(shape: &Shape, v: &J) -> Result<Cell, String> {
    let int = |v: &J, signed: bool| -> Result<Cell, String> {
        if signed {
            v.as_i64().map(|i| Cell::Int(i as i128)).ok_or_else(|| format!("not an integer: {v}"))
        } else {
            v.as_u64().map(|u| Cell::UInt(u as u128)).ok_or_else(|| format!("not an unsigned integer: {v}"))
        }
    };
    Ok(match shape {
        _ if v.is_null() && !matches!(shape, Shape::Json | Shape::Option(_) | Shape::Map(..) | Shape::Seq(_) | Shape::Tuple(_) | Shape::Id { .. }) => {
            return Err(format!("a {shape:?} is null (a float that wasn't a number?)"));
        }
        Shape::Bool => Cell::Bool(v.as_bool().ok_or_else(|| format!("not a bool: {v}"))?),
        Shape::I8 | Shape::I16 | Shape::I32 | Shape::I64 | Shape::I128 => int(v, true)?,
        Shape::U8 | Shape::U16 | Shape::U32 | Shape::U64 | Shape::U128 => int(v, false)?,
        Shape::F32 | Shape::F64 => Cell::Float(v.as_f64().ok_or_else(|| format!("not a number: {v}"))?),
        Shape::Char | Shape::String => Cell::Text(v.as_str().ok_or_else(|| format!("not a string: {v}"))?.to_string()),
        Shape::Seq(inner) if **inner == Shape::U8 => {
            let a = v.as_array().ok_or_else(|| format!("not bytes: {v}"))?;
            Cell::Bytes(a.iter().map(|b| b.as_u64().filter(|b| *b < 256).map(|b| b as u8).ok_or_else(|| format!("not a byte: {b}"))).collect::<Result<_, _>>()?)
        }
        Shape::Time(_) => Cell::Time(timefmt::read(v)?),
        Shape::Date => Cell::Date(v.as_str().ok_or_else(|| format!("not a date: {v}"))?.parse().map_err(|e: haplak_db::NotADate| e.to_string())?),
        Shape::Id { key, .. } => cell(key, v)?,
        Shape::Option(inner) => match (v, kind_of(inner)) {
            (J::Null, _) => Cell::Null,
            (_, (_, true)) => Cell::Json(v.to_string()),
            _ => cell(inner, v)?,
        },
        _ if v.is_null() => Cell::Null,
        _ => Cell::Json(v.to_string()),
    })
}

/// A blob field's commitment, from what serde wrote: `{"c": .., "len": ..}`.
pub fn commitment(v: &J) -> Option<String> {
    v.get("c").and_then(J::as_str).map(str::to_string)
}

/// A row's cells, in the table's column order, from the JSON of its current-version value.
pub fn row(table: &Table, value: &J, blobs: &mut dyn Blobs) -> Result<Vec<Cell>, String> {
    let obj = value.as_object().ok_or_else(|| format!("{}: a row isn't a JSON object", table.model_name))?;
    let mut cells = Vec::with_capacity(table.columns.len());
    for c in &table.columns {
        let v = obj.get(&c.field).unwrap_or(&J::Null);
        let cell = match &c.from {
            From::Field(shape) => cell(shape, v).map_err(|e| format!("{}.{}: {e}", table.name, c.name))?,
            From::Flatten => {
                let claimed: Vec<&str> = table.columns.iter().map(|c| c.field.as_str()).collect();
                let rest: serde_json::Map<String, J> = obj.iter().filter(|(k, _)| !claimed.contains(&k.as_str())).map(|(k, v)| (k.clone(), v.clone())).collect();
                Cell::Json(J::Object(rest).to_string())
            }
            From::Blob => match commitment(v) {
                Some(hex) => {
                    blobs.copy(&hex)?;
                    Cell::Text(hex)
                }
                None => Cell::Null,
            },
        };
        cells.push(cell);
    }
    Ok(cells)
}

/// The primary key's cell, from a removed row's encoded key.
pub fn key_cell(table: &Table, key: &haplak_db::Key) -> Result<Cell, String> {
    let json = haplak_db::core::key::decode_key(key, &table.primary_shape)?;
    cell(&table.primary_shape, &json)
}

/// The primary key's value as JSON, from an encoded key (for JSON exports).
pub fn key_json(table: &Table, key: &haplak_db::Key) -> Result<J, String> {
    haplak_db::core::key::decode_key(key, &table.primary_shape)
}

#[cfg(test)]
mod tests {
    use super::*;
    use haplak_db::{FieldDef, TimeSource};
    use serde_json::json;

    /// Records the blobs a row would copy.
    #[derive(Default)]
    struct Copied(Vec<String>);
    impl Blobs for Copied {
        fn copy(&mut self, c: &str) -> Result<(), String> {
            self.0.push(c.to_string());
            Ok(())
        }
    }

    fn fields() -> FieldsDef {
        let mut id = FieldDef::new("id", Shape::U64);
        id.primary = true;
        let mut email = FieldDef::new("email", Shape::String);
        email.index = Some("email".into());
        let mut phone = FieldDef::new("phone", Shape::String);
        phone.export_skip = true;
        FieldsDef {
            fields: vec![
                id,
                email,
                FieldDef::new("nick", Shape::Option(Box::new(Shape::String))),
                FieldDef::new("tags", Shape::Seq(Box::new(Shape::String))),
                FieldDef::new("photo", Shape::Seq(Box::new(Shape::U8))),
                FieldDef::new("at", Shape::Time(TimeSource::Agreed)),
                FieldDef::new("day", Shape::Option(Box::new(Shape::Date))),
                FieldDef::new("picture", Shape::Option(Box::new(Shape::Blob))),
                phone,
            ],
        }
    }

    fn def() -> ModelDef {
        let schema = haplak_db::Schema::new().model(3, "AuthSettings", 2, &[("email", true)]);
        schema.models[&3].clone()
    }

    #[test]
    fn names_kinds_and_cells() {
        assert_eq!(snake_case("AuthSettings"), "auth_settings");
        assert_eq!(snake_case("HTTPServer"), "http_server");
        assert_eq!(snake_case("User"), "user");
        let t = table(3, &fields(), &[], &def(), false).unwrap();
        assert_eq!(t.name, "auth_settings");
        assert_eq!(t.primary, "id");
        assert_eq!(t.indexes, vec![Index { name: "email".into(), columns: vec!["email".into()], unique: true, references: None }]);
        let kinds: Vec<(&str, &Kind, bool)> = t.columns.iter().map(|c| (c.name.as_str(), &c.kind, c.nullable)).collect();
        assert_eq!(
            kinds,
            vec![
                ("id", &Kind::Int { bytes: 8, signed: false }, false),
                ("email", &Kind::Text, false),
                ("nick", &Kind::Text, true),
                ("tags", &Kind::Json, true),
                ("photo", &Kind::Bytes, false),
                ("at", &Kind::Time, false),
                ("day", &Kind::Date, true),
                ("picture", &Kind::Commitment, true),
            ],
            "the skipped field is left out"
        );
        let v = json!({"id": 7, "email": "a@b", "nick": null, "tags": ["x"], "photo": [1, 2], "at": 1000, "day": "2026-12-24", "picture": {"c": "c0ffee", "len": 3}, "phone": "0100"});
        let mut copied = Copied::default();
        let cells = row(&t, &v, &mut copied).unwrap();
        assert_eq!(cells[0], Cell::UInt(7));
        assert_eq!(cells[2], Cell::Null);
        assert_eq!(cells[3], Cell::Json(r#"["x"]"#.into()));
        assert_eq!(cells[4], Cell::Bytes(vec![1, 2]));
        assert_eq!(cells[5], Cell::Time(Instant { secs: 1, nanos: 0 }));
        assert_eq!(cells[6], Cell::Date(haplak_db::Date::new(2026, 12, 24).unwrap()));
        assert_eq!(cells[7], Cell::Text("c0ffee".into()));
        assert_eq!(copied.0, ["c0ffee"]);
        let v = json!({"id": 7, "email": "a@b", "nick": null, "tags": [], "photo": [], "at": 0, "day": null, "picture": null, "phone": "0100"});
        assert_eq!(row(&t, &v, &mut Copied::default()).unwrap()[6..], [Cell::Null, Cell::Null]);
    }

    #[test]
    fn a_reference_is_a_column_of_its_keys_type() {
        let id = |key: Shape| Shape::Id { model: "User".into(), key: Box::new(key) };
        let mut pk = FieldDef::new("id", Shape::U64);
        pk.primary = true;
        let fields = FieldsDef {
            fields: vec![
                pk,
                FieldDef::new("customer", id(Shape::String)),
                FieldDef::new("referrer", Shape::Option(Box::new(id(Shape::U32)))),
                FieldDef::new("products", Shape::Seq(Box::new(id(Shape::U64)))),
            ],
        };
        let t = table(3, &fields, &[], &def(), false).unwrap();
        let kinds: Vec<(&Kind, bool)> = t.columns.iter().skip(1).map(|c| (&c.kind, c.nullable)).collect();
        assert_eq!(kinds, [(&Kind::Text, false), (&Kind::Int { bytes: 4, signed: false }, true), (&Kind::Json, true)]);
        let cells = row(&t, &json!({"id": 1, "customer": "ann", "referrer": null, "products": [7]}), &mut Copied::default()).unwrap();
        assert_eq!(cells[1..], [Cell::Text("ann".into()), Cell::Null, Cell::Json("[7]".into())]);
        assert_eq!(row(&t, &json!({"id": 1, "customer": "ann", "referrer": 9, "products": []}), &mut Copied::default()).unwrap()[2], Cell::UInt(9));
        assert!(row(&t, &json!({"id": 1, "customer": null, "referrer": null, "products": []}), &mut Copied::default()).is_err(), "a reference isn't nullable");
    }

    #[test]
    fn a_backup_keeps_skipped_fields() {
        let t = table(3, &fields(), &[], &def(), true).unwrap();
        let names: Vec<&str> = t.columns.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(&names[7..], ["picture", "phone"]);
    }

    #[test]
    fn removed_rows_keys_decode() {
        use haplak_db::ToKey;
        let t = table(3, &fields(), &[], &def(), false).unwrap();
        assert_eq!(key_cell(&t, &7u64.to_key()).unwrap(), Cell::UInt(7));
    }
}
