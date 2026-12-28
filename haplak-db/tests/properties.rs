//! What must hold of any key, and of anything typed at the console: tried on random ones, so not
//! beside the pure code it tests.

use haplak_db::KeyRange;
use haplak_db::pure::console::{key_bytes, key_range, key_text, parse, words};
use haplak_db::pure::fields::{Shape, TimeSource};
use haplak_db::pure::key::{Key, ToKey, f64_bits};
use proptest::prelude::*;
use serde_json::json;
use std::cmp::Ordering;

/// The order keys must reproduce: the values', with floats compared as `f64_bits`
/// defines (so `-0.0 == 0.0`, and NaN is one value above infinity).
fn float_cmp(a: f64, b: f64) -> Ordering {
    f64_bits(a).cmp(&f64_bits(b))
}

fn agrees<T: ToKey + Ord>(a: &T, b: &T) -> bool {
    a.cmp(b) == a.to_key().cmp(&b.to_key())
}

proptest! {
    #[test]
    fn integers_keep_their_order(a: i64, b: i64, c: u32, d: u32, e: i8, f: i8, g: i128, h: i128) {
        prop_assert!(agrees(&a, &b) && agrees(&c, &d) && agrees(&e, &f) && agrees(&g, &h));
    }

    #[test]
    fn floats_keep_their_order(a: f64, b: f64) {
        prop_assert_eq!(float_cmp(a, b), a.to_key().cmp(&b.to_key()));
        if a < b {
            prop_assert!(a.to_key() < b.to_key());
        }
    }

    #[test]
    fn strings_keep_their_order(a in "[a\\x00\\x01b\u{e9}]{0,6}", b in "[a\\x00\\x01b\u{e9}]{0,6}") {
        prop_assert!(agrees(&a, &b));
    }

    #[test]
    fn composite_keys_sort_field_by_field_and_never_collide(
        a in ("[ab\\x00]{0,3}", any::<i16>(), proptest::option::of("[ab\\x00]{0,2}")),
        b in ("[ab\\x00]{0,3}", any::<i16>(), proptest::option::of("[ab\\x00]{0,2}")),
    ) {
        prop_assert!(agrees(&a, &b));
        prop_assert_eq!(a == b, a.to_key() == b.to_key());
    }

    #[test]
    fn sequences_keep_their_order(a in proptest::collection::vec(any::<u8>(), 0..5), b in proptest::collection::vec(any::<u8>(), 0..5),
                                  c in proptest::collection::vec("[a\\x00]{0,2}", 0..3), d in proptest::collection::vec("[a\\x00]{0,2}", 0..3)) {
        prop_assert!(agrees(&a, &b) && agrees(&c, &d));
    }

    #[test]
    fn nested_options_and_tuples(a: (Option<Option<u8>>, bool, char), b: (Option<Option<u8>>, bool, char)) {
        prop_assert!(agrees(&a, &b));
    }
}

proptest! {
    /// Any string key is found by what is shown for it, alone or beside another.
    #[test]
    fn any_string_round_trips(a in any::<String>(), b in any::<String>()) {
        let shape = Shape::Tuple(vec![Shape::String, Shape::String]);
        let text = key_text(&shape, &json!([a, b]));
        prop_assert_eq!(Key(key_bytes(&shape, &text).unwrap()), (a.as_str(), b.as_str()).to_key());
        prop_assert_eq!(words(&format!("get Page {text}")).unwrap().len(), 3);
        let one = key_text(&Shape::String, &json!(a));
        prop_assert_eq!(key_range(&Shape::String, &one).unwrap(), KeyRange::all().under(&a.to_key().0));
    }

    /// Nothing typed makes it panic.
    #[test]
    fn anything_may_be_typed(line in any::<String>()) {
        let _ = parse(&line);
        for shape in [Shape::U64, Shape::String, Shape::Char, Shape::Json, Shape::Date, Shape::Time(TimeSource::Cluster), Shape::Tuple(vec![Shape::String, Shape::I8])] {
            let _ = key_range(&shape, &line);
        }
    }
}
