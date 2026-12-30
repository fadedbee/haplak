//! The ids of what `:animate` is on.
//!
//! The browser alters the page it has to match the new one, and pairs up elements by their ids, or
//! by their order if they have none. So a row needs an id, or the one that seems to come or go is
//! the last. The template macro makes it from the template's struct, the element's number there and
//! the list's `:key`: `home-1-42`. The rest is in `app.js`, and the stylesheet beside it.

/// A key as part of an id: letters, digits, `-` and `.` as they are, and any other character as
/// its code (`_20_` for a space), as an id can't hold a space, and so that no two keys give the same.
pub fn id_part(key: &str) -> String {
    let mut out = String::with_capacity(key.len());
    for c in key.chars() {
        if c.is_alphanumeric() || c == '-' || c == '.' {
            out.push(c);
        } else {
            out.push_str(&format!("_{:x}_", c as u32));
        }
    }
    out
}

/// An id that more than one element with `:animate` has, if any does.
pub fn repeated_id(html: &str) -> Option<&str> {
    let mut seen = std::collections::HashSet::new();
    // (A `<` in text or an attribute is escaped, so each starts a tag, or is in a script.)
    html.split('<').filter(|tag| tag.contains(" data-haplak-animate=\"")).find_map(|tag| {
        let (_, id) = tag.split_once(" id=\"")?;
        let (id, _) = id.split_once('"')?;
        (!seen.insert(id)).then_some(id)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_can_be_any_text() {
        assert_eq!(id_part("42"), "42");
        assert_eq!(id_part("Earl Grey, <hot>"), "Earl_20_Grey_2c__20__3c_hot_3e_");
        assert_eq!(id_part("thé-1.5"), "thé-1.5");
        assert_eq!(id_part("\"'&"), "_22__27__26_");
    }

    #[test]
    fn no_two_keys_give_the_same_part() {
        let keys = ["a b", "a_b", "a_20_b", "a  b", "a__b", "a\tb", "ab", "_", "__", "_5f_", " ", ""];
        let parts: std::collections::HashSet<String> = keys.iter().map(|k| id_part(k)).collect();
        assert_eq!(parts.len(), keys.len(), "{parts:?}");
    }

    #[test]
    fn an_id_that_two_animated_elements_have_is_found() {
        let row = |id: &str| format!("<li id=\"{id}\" data-haplak-animate=\"row\">x</li>");
        assert_eq!(repeated_id(&[row("a"), row("b"), "<p id=\"a\">not animated</p>".into()].concat()), None);
        assert_eq!(repeated_id(&[row("a"), row("b"), row("a")].concat()), Some("a"));
        assert_eq!(repeated_id("<b data-haplak-animate=\"value\">1</b><b data-haplak-animate=\"value\">1</b>"), None);
    }
}
