//! A [`Plan`] as text, for tests and the console's `explain`:
//! `index stock <= 5; filter NOT discontinued`.

use super::parse::{Count, Expr, Literal, OrderItem, Value};
use super::plan::{Access, Aggregate, GroupItem, JoinBy, KeyRange, KeyRef, OrderPlan, Plan};

/// What a plan reads, filters, sorts and limits, in the order it does them.
pub fn explain(p: &Plan) -> String {
    let mut parts = Vec::new();
    let mut access = match &p.access {
        Access::Full => "every row".to_string(),
        Access::Range { key, range } => format!("{} {}", key_name(key), range_text(range)),
        Access::Lookups { key, eq, values } => {
            let mut s = format!("look up {}", key_name(key));
            for v in eq {
                s += &format!(" = {},", value(v));
            }
            s + &format!(" IN ({})", values.iter().map(value).collect::<Vec<_>>().join(", "))
        }
        Access::InOrder { key, .. } => format!("{}, in order", key_name(key)),
    };
    match &p.aggregate {
        None | Some(Aggregate::Count) => {}
        Some(Aggregate::Groups { items, .. }) => {
            access = format!("groups of {access}");
            if items.contains(&GroupItem::Count) {
                access += ", counted";
            }
            for i in items {
                if let GroupItem::Sum(s) = i {
                    access += &format!(", with sum {s}");
                }
            }
        }
        Some(Aggregate::Sum { sum }) => {
            access = match p.access {
                Access::Full => format!("sum {sum}"),
                _ => format!("sum {sum}, over {access}"),
            }
        }
        Some(Aggregate::End { max }) => access = format!("{} key of {access}", if *max { "last" } else { "first" }),
    }
    let mut sort = None;
    match &p.order {
        OrderPlan::AsRead => {}
        OrderPlan::Reversed => access += ", reversed",
        OrderPlan::Sorted(items) => sort = Some(format!("sort by {}", items.iter().map(order_item).collect::<Vec<_>>().join(", "))),
    }
    parts.push(access);
    for j in &p.joins {
        let by = match &j.by {
            JoinBy::Get => "its primary key".to_string(),
            JoinBy::AllBy(i) => format!("index {i}"),
        };
        parts.push(format!("join {} by {by} on {} = {}", j.model, j.from.text(), j.to.text()));
    }
    if let Some(f) = &p.filter {
        parts.push(format!("filter {}", expr(f)));
    }
    parts.extend(sort);
    if let Some(l) = &p.limit {
        parts.push(format!("limit {}", count(l)));
    }
    parts.join("; ")
}

fn key_name(k: &KeyRef) -> String {
    match k {
        KeyRef::PrimaryKey => "primary key".to_string(),
        KeyRef::Index(n) => format!("index {n}"),
    }
}

fn range_text(r: &KeyRange) -> String {
    if r.is_all() {
        return "(all)".to_string();
    }
    let mut parts: Vec<String> = r.eq.iter().map(|v| format!("= {}", value(v))).collect();
    match (&r.from, &r.to) {
        (Some((lo, true)), Some((hi, true))) => parts.push(format!("BETWEEN {} AND {}", value(lo), value(hi))),
        (from, to) => {
            let mut bounds = Vec::new();
            if let Some((v, incl)) = from {
                bounds.push(format!("{} {}", if *incl { ">=" } else { ">" }, value(v)));
            }
            if let Some((v, incl)) = to {
                bounds.push(format!("{} {}", if *incl { "<=" } else { "<" }, value(v)));
            }
            if !bounds.is_empty() {
                parts.push(bounds.join(" AND "));
            }
        }
    }
    if let Some(p) = &r.prefix {
        parts.push(format!("LIKE {}", quoted(&format!("{p}%"))));
    }
    if parts.is_empty() { "(all)".to_string() } else { parts.join(", ") }
}

fn order_item(o: &OrderItem) -> String {
    if o.desc { format!("{} DESC", o.text()) } else { o.text() }
}

pub fn count(c: &Count) -> String {
    match c {
        Count::Number(n, _) => n.to_string(),
        Count::Hole { text, .. } => format!("{{{text}}}"),
    }
}

/// A value as a query would write it.
pub fn value(v: &Value) -> String {
    match v {
        Value::Literal(Literal::Number(n), _) => n.clone(),
        Value::Literal(Literal::Str(s), _) => quoted(s),
        Value::Literal(Literal::Bool(b), _) => if *b { "TRUE" } else { "FALSE" }.to_string(),
        Value::Hole { text, .. } => format!("{{{text}}}"),
    }
}

fn quoted(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

/// An expression as a query would write it, bracketed only where `OR` is inside `AND` or `NOT`.
pub fn expr(e: &Expr) -> String {
    fn inner(e: &Expr, in_and: bool) -> String {
        match e {
            Expr::Or(a, b) => {
                let s = format!("{} OR {}", inner(a, false), inner(b, false));
                if in_and { format!("({s})") } else { s }
            }
            Expr::And(a, b) => format!("{} AND {}", inner(a, true), inner(b, true)),
            Expr::Not(e, _) => match **e {
                Expr::Field(_) | Expr::Cmp { .. } | Expr::IsNull { .. } => format!("NOT {}", inner(e, true)),
                _ => format!("NOT ({})", inner(e, false)),
            },
            Expr::Cmp { field, op, value: v } => format!("{} {} {}", field.text(), op.text(), value(v)),
            Expr::Between { field, low, high } => format!("{} BETWEEN {} AND {}", field.text(), value(low), value(high)),
            Expr::In { field, values } => format!("{} IN ({})", field.text(), values.iter().map(value).collect::<Vec<_>>().join(", ")),
            Expr::InHole { field, hole } => format!("{} IN {}", field.text(), value(hole)),
            Expr::Like { field, prefix, .. } => format!("{} LIKE {}", field.text(), quoted(&format!("{prefix}%"))),
            Expr::IsNull { field, not } => format!("{} IS {}NULL", field.text(), if *not { "NOT " } else { "" }),
            Expr::Field(f) => f.text(),
        }
    }
    inner(e, false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::lexer::lex;
    use crate::core::parse::{parse, Dialect};

    /// A filter's text, read back, is the same filter.
    #[test]
    fn filters_read_back_as_written() {
        for text in [
            "a = 1 AND (b < 2 OR NOT c) AND d IS NOT NULL",
            r#"NOT (a IN (1, 2)) AND b LIKE "x\"y%" AND c BETWEEN -1 AND 1.5 AND e != TRUE"#,
            "a OR b AND c",
        ] {
            let q = parse(&lex(&format!("FROM M WHERE {text}")).unwrap(), Dialect::Console).unwrap();
            let e = q.filter.unwrap().1;
            let again = parse(&lex(&format!("FROM M WHERE {}", expr(&e))).unwrap(), Dialect::Console).unwrap().filter.unwrap().1;
            assert_eq!(expr(&again), expr(&e), "{text}");
        }
    }
}
