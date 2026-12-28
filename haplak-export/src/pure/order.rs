//! The order an import writes models in, so that every checked reference names a row already
//! written: a model after the models it refers to. A reference that can't be (to its own
//! model, or round a cycle) is *deferred*: written as none first, and filled in once every
//! model is in.
//!
//! Pure: no IO, clocks or threads.

use std::collections::{BTreeMap, BTreeSet};

/// One model's checked references: `(field, the model it refers to)`.
pub type References = Vec<(String, String)>;

/// The models in the order to write them, and each model's deferred fields.
pub fn load_order(models: &BTreeMap<String, References>) -> (Vec<String>, BTreeMap<String, Vec<String>>) {
    let mut remaining: BTreeSet<&str> = models.keys().map(String::as_str).collect();
    let (mut order, mut deferred) = (Vec::new(), BTreeMap::new());
    while !remaining.is_empty() {
        // The first model whose other targets are all written (or not imported); if a cycle
        // leaves none, the first left.
        let ready = |m: &str| models[m].iter().all(|(_, t)| t == m || !remaining.contains(t.as_str()));
        let next = remaining.iter().copied().find(|m| ready(m)).or_else(|| remaining.iter().next().copied()).expect("not empty");
        let later: Vec<String> = models[next].iter().filter(|(_, t)| remaining.contains(t.as_str())).map(|(f, _)| f.clone()).collect();
        if !later.is_empty() {
            deferred.insert(next.to_string(), later);
        }
        remaining.remove(next);
        order.push(next.to_string());
    }
    (order, deferred)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refs(list: &[(&str, &[(&str, &str)])]) -> BTreeMap<String, References> {
        list.iter().map(|(m, r)| (m.to_string(), r.iter().map(|(f, t)| (f.to_string(), t.to_string())).collect())).collect()
    }

    #[test]
    fn referenced_models_come_first() {
        let m = refs(&[("Order", &[("customer", "User"), ("product", "Product")]), ("Product", &[("category", "Category")]), ("User", &[]), ("Category", &[])]);
        let (order, deferred) = load_order(&m);
        assert_eq!(order, ["Category", "Product", "User", "Order"]);
        assert!(deferred.is_empty());
    }

    #[test]
    fn a_reference_to_its_own_model_or_round_a_cycle_is_deferred() {
        let m = refs(&[("User", &[("invited_by", "User")]), ("A", &[("b", "B")]), ("B", &[("a", "A")]), ("Order", &[("customer", "User"), ("gift", "Missing")])]);
        let (order, deferred) = load_order(&m);
        assert_eq!(order, ["User", "Order", "A", "B"]);
        assert_eq!(deferred, BTreeMap::from([("A".to_string(), vec!["b".to_string()]), ("User".to_string(), vec!["invited_by".to_string()])]));
    }
}
