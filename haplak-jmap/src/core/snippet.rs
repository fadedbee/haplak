//! Search snippets (RFC 8621 §5): where a search's words were found, marked.

use super::query::Filter;

/// The words a filter looks for in a message's subject and body.
pub fn terms(filter: &Filter) -> Vec<String> {
    let mut terms = Vec::new();
    for c in filter.positive() {
        for key in ["text", "subject", "body"] {
            if let Some(t) = c.get(key).and_then(|v| v.as_str()).map(str::trim).filter(|t| !t.is_empty()) {
                terms.push(t.to_lowercase());
            }
        }
    }
    terms.sort();
    terms.dedup();
    terms
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// Where each term is in `text`, by byte, not overlapping: compared in lower case, which
/// keeps the length of most text; where it wouldn't, nothing is found.
fn found(text: &str, terms: &[String]) -> Vec<(usize, usize)> {
    let lower = text.to_lowercase();
    if lower.len() != text.len() {
        return Vec::new();
    }
    let mut spans: Vec<(usize, usize)> = terms.iter().flat_map(|t| lower.match_indices(t.as_str()).map(|(i, m)| (i, i + m.len())).collect::<Vec<_>>()).collect();
    spans.sort();
    let mut kept: Vec<(usize, usize)> = Vec::new();
    for s in spans {
        if kept.last().is_none_or(|k| s.0 >= k.1) {
            kept.push(s);
        }
    }
    kept
}

fn marked(text: &str, spans: &[(usize, usize)]) -> String {
    let mut out = String::new();
    let mut at = 0;
    for &(start, end) in spans {
        out.push_str(&escape(&text[at..start]));
        out.push_str("<mark>");
        out.push_str(&escape(&text[start..end]));
        out.push_str("</mark>");
        at = end;
    }
    out.push_str(&escape(&text[at..]));
    out
}

/// The subject, marked, if a term is in it.
pub fn subject(subject: &str, terms: &[String]) -> Option<String> {
    let spans = found(subject, terms);
    (!spans.is_empty()).then(|| marked(subject, &spans))
}

/// Up to 255 characters of the body around the first term found in it, marked.
pub fn preview(body: &str, terms: &[String]) -> Option<String> {
    let body = body.split_whitespace().collect::<Vec<_>>().join(" ");
    let spans = found(&body, terms);
    let first = spans.first()?.0;
    let mut start = first.saturating_sub(60);
    while !body.is_char_boundary(start) {
        start -= 1;
    }
    let mut end = (start + 255).min(body.len());
    while !body.is_char_boundary(end) {
        end -= 1;
    }
    let inside: Vec<(usize, usize)> = spans.iter().filter(|s| s.0 >= start && s.1 <= end).map(|s| (s.0 - start, s.1 - start)).collect();
    Some(marked(&body[start..end], &inside))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_words_are_marked() {
        let filter = Filter::parse(&json!({"operator": "OR", "conditions": [{"text": "Beans"}, {"subject": "up"}, {"operator": "NOT", "conditions": [{"body": "peas"}]}]})).unwrap();
        let terms = terms(&filter);
        assert_eq!(terms, ["beans", "up"]);
        assert_eq!(subject("Are the beans up? <yes>", &terms).as_deref(), Some("Are the <mark>beans</mark> <mark>up</mark>? &lt;yes&gt;"));
        assert_eq!(subject("Peas", &terms), None);
        let body = format!("{} The runner BEANS are climbing.", "word ".repeat(40));
        let p = preview(&body, &terms).unwrap();
        assert!(p.contains("<mark>BEANS</mark>") && !p.starts_with("word word word word word word word word word word word word"), "{p}");
        assert_eq!(preview("nothing", &terms), None);
    }
}
