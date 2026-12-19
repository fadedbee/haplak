//! `/query`'s arguments (RFC 8620 §5.5): filters, sorts, and the window of results asked
//! for.

use super::error::MethodError;
use serde_json::{Map, Value};

/// A filter: conditions, combined.
#[derive(Clone, Debug, PartialEq)]
pub enum Filter {
    And(Vec<Filter>),
    Or(Vec<Filter>),
    /// None of them.
    Not(Vec<Filter>),
    Condition(Map<String, Value>),
}

impl Filter {
    pub fn parse(value: &Value) -> Result<Filter, MethodError> {
        let Value::Object(map) = value else { return Err(MethodError::invalid_arguments("A filter is an object")) };
        let Some(operator) = map.get("operator") else { return Ok(Filter::Condition(map.clone())) };
        let conditions = match map.get("conditions") {
            Some(Value::Array(c)) => c.iter().map(Filter::parse).collect::<Result<Vec<_>, _>>()?,
            _ => return Err(MethodError::invalid_arguments("A filter's operator needs conditions")),
        };
        match operator.as_str() {
            Some("AND") => Ok(Filter::And(conditions)),
            Some("OR") => Ok(Filter::Or(conditions)),
            Some("NOT") => Ok(Filter::Not(conditions)),
            _ => Err(MethodError::unsupported_filter("The operator is AND, OR or NOT")),
        }
    }

    /// Whether `test` says yes to it, as a whole.
    pub fn test<E>(&self, test: &mut impl FnMut(&Map<String, Value>) -> Result<bool, E>) -> Result<bool, E> {
        Ok(match self {
            Filter::Condition(c) => test(c)?,
            Filter::And(all) => {
                for f in all {
                    if !f.test(test)? {
                        return Ok(false);
                    }
                }
                true
            }
            Filter::Or(any) => {
                for f in any {
                    if f.test(test)? {
                        return Ok(true);
                    }
                }
                false
            }
            Filter::Not(none) => {
                for f in none {
                    if f.test(test)? {
                        return Ok(false);
                    }
                }
                true
            }
        })
    }

    /// Every condition, wherever it is.
    pub fn conditions(&self) -> Vec<&Map<String, Value>> {
        match self {
            Filter::Condition(c) => vec![c],
            Filter::And(f) | Filter::Or(f) | Filter::Not(f) => f.iter().flat_map(Filter::conditions).collect(),
        }
    }

    /// The conditions that must hold for anything it lets through: at its top, and in ANDs.
    pub fn required(&self) -> Vec<&Map<String, Value>> {
        match self {
            Filter::Condition(c) => vec![c],
            Filter::And(f) => f.iter().flat_map(Filter::required).collect(),
            Filter::Or(_) | Filter::Not(_) => Vec::new(),
        }
    }

    /// The conditions that a match is found by, for snippets: all but those under NOT.
    pub fn positive(&self) -> Vec<&Map<String, Value>> {
        match self {
            Filter::Condition(c) => vec![c],
            Filter::And(f) | Filter::Or(f) => f.iter().flat_map(Filter::positive).collect(),
            Filter::Not(_) => Vec::new(),
        }
    }
}

/// How to sort.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Comparator {
    pub property: String,
    pub ascending: bool,
    /// For `hasKeyword` and the like.
    pub keyword: Option<String>,
}

/// The sort asked for, each property being one of `allowed`.
pub fn sort(value: Option<&Value>, allowed: &[&str]) -> Result<Vec<Comparator>, MethodError> {
    let Some(value) = value.filter(|v| !v.is_null()) else { return Ok(Vec::new()) };
    let Value::Array(items) = value else { return Err(MethodError::invalid_arguments("sort is a list")) };
    let mut all = Vec::new();
    for item in items {
        let Some(property) = item["property"].as_str() else { return Err(MethodError::invalid_arguments("A comparator needs a property")) };
        if !allowed.contains(&property) {
            return Err(MethodError::unsupported_sort(format!("Can't sort by {property}")));
        }
        if let Some(c) = item.get("collation").and_then(Value::as_str)
            && !COLLATIONS.contains(&c)
        {
            return Err(MethodError::unsupported_sort(format!("The collation {c} isn't offered")));
        }
        let keyword = item.get("keyword").and_then(Value::as_str).map(str::to_lowercase);
        all.push(Comparator { property: property.into(), ascending: item.get("isAscending").and_then(Value::as_bool).unwrap_or(true), keyword });
    }
    Ok(all)
}

/// The collations offered: names compared without regard to ASCII case, or as they are.
pub const COLLATIONS: [&str; 2] = ["i;ascii-casemap", "i;octet"];

/// Which of the results to give.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Window {
    pub position: i64,
    pub anchor: Option<String>,
    pub anchor_offset: i64,
    pub limit: Option<usize>,
}

impl Window {
    pub fn parse(args: &Map<String, Value>) -> Result<Window, MethodError> {
        let int = |name: &str| match args.get(name) {
            None | Some(Value::Null) => Ok(0),
            Some(v) => v.as_i64().ok_or_else(|| MethodError::invalid_arguments(format!("{name} is a number"))),
        };
        let limit = match args.get("limit") {
            None | Some(Value::Null) => None,
            Some(v) => Some(v.as_u64().ok_or_else(|| MethodError::invalid_arguments("limit is a number, not negative"))? as usize),
        };
        let anchor = args.get("anchor").and_then(Value::as_str).map(String::from);
        Ok(Window { position: int("position")?, anchor, anchor_offset: int("anchorOffset")?, limit })
    }

    /// The results in the window, of `ids` (all, sorted), and where it starts. At most
    /// `most` are given.
    pub fn apply(&self, ids: &[String], most: usize) -> Result<(usize, Vec<String>), MethodError> {
        let n = ids.len() as i64;
        let start = match &self.anchor {
            Some(anchor) => {
                let at = ids.iter().position(|i| i == anchor).ok_or_else(MethodError::anchor_not_found)? as i64;
                (at + self.anchor_offset).max(0)
            }
            None if self.position < 0 => (n + self.position).max(0),
            None => self.position,
        }
        .min(n) as usize;
        let limit = self.limit.unwrap_or(most).min(most);
        Ok((start, ids[start..].iter().take(limit).cloned().collect()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn filters_combine() {
        let f = Filter::parse(&json!({"operator": "AND", "conditions": [{"a": 1}, {"operator": "NOT", "conditions": [{"b": 1}]}]})).unwrap();
        let has = |set: &[&str]| f.test(&mut |c: &Map<String, Value>| Ok::<_, ()>(c.keys().all(|k| set.contains(&k.as_str())))).unwrap();
        assert!(has(&["a"]) && !has(&["a", "b"]) && !has(&[]));
        assert_eq!(f.conditions().len(), 2);
        assert_eq!(f.required().len(), 1);
        assert_eq!(f.positive().len(), 1);
        assert!(Filter::parse(&json!({"operator": "XOR", "conditions": []})).is_err());
        assert!(Filter::parse(&json!({"operator": "AND"})).is_err());
        assert!(Filter::parse(&json!([])).is_err());
    }

    #[test]
    fn sorts_are_checked() {
        let s = sort(Some(&json!([{"property": "receivedAt", "isAscending": false}, {"property": "hasKeyword", "keyword": "$Flagged"}])), &["receivedAt", "hasKeyword"]).unwrap();
        assert_eq!(s[0], Comparator { property: "receivedAt".into(), ascending: false, keyword: None });
        assert_eq!(s[1].keyword.as_deref(), Some("$flagged"));
        assert_eq!(sort(Some(&json!([{"property": "size"}])), &["receivedAt"]).unwrap_err().kind, "unsupportedSort");
        assert_eq!(sort(Some(&json!([{"property": "size", "collation": "i;unicode-casemap"}])), &["size"]).unwrap_err().kind, "unsupportedSort");
        assert!(sort(None, &[]).unwrap().is_empty());
    }

    #[test]
    fn windows_of_results() {
        let ids: Vec<String> = (0..10).map(|i| format!("e{i}")).collect();
        let w = |v: Value| Window::parse(v.as_object().unwrap()).unwrap();
        assert_eq!(w(json!({"position": 2, "limit": 3})).apply(&ids, 100).unwrap(), (2, vec!["e2".into(), "e3".into(), "e4".into()]));
        assert_eq!(w(json!({"position": -2})).apply(&ids, 100).unwrap().0, 8);
        assert_eq!(w(json!({"position": 20})).apply(&ids, 100).unwrap(), (10, vec![]));
        assert_eq!(w(json!({"anchor": "e5", "anchorOffset": -1, "limit": 2})).apply(&ids, 100).unwrap(), (4, vec!["e4".into(), "e5".into()]));
        assert_eq!(w(json!({"anchor": "x"})).apply(&ids, 100).unwrap_err().kind, "anchorNotFound");
        assert_eq!(w(json!({})).apply(&ids, 3).unwrap().1.len(), 3);
        assert!(Window::parse(json!({"limit": -1}).as_object().unwrap()).is_err());
    }
}
