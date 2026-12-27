//! First normal form, checked: every field of every table the shop's
//! database holds, haplak's own among them, holds one value.

// ANCHOR: tables
use haplak::db::Shape;

/// Whether a field of this shape holds one value, or none.
fn one_value(shape: &Shape) -> bool {
    match shape {
        Shape::Seq(_) | Shape::Map(..) | Shape::Tuple(_) => false,
        Shape::Json => false, // a struct, say
        Shape::Option(inner) => one_value(inner),
        Shape::Id { key, .. } => one_value(key),
        _ => true,
    }
}

#[test]
fn every_field_of_every_table_holds_one_value() {
    let models = shop::app().unwrap().models().unwrap(); // <1>
    for table in models.codecs() {
        for field in &table.fields.fields {
            let named = format!("{}.{}", table.name, field.name);
            assert!(one_value(&field.shape), "{named}: {field:?}");
        }
    }
}
// ANCHOR_END: tables
