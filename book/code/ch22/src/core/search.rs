//! Search: the words a product is found by, and the key range a word, or
//! the start of one, covers.

use std::collections::BTreeSet;

// ANCHOR: words
/// The words in some text, as the index keeps them: lower case, letters
/// and digits only, at least two long.
pub fn words(text: &str) -> BTreeSet<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.chars().count() >= 2)
        .map(str::to_lowercase)
        .collect()
}

/// The keys that start with `prefix`: from `(prefix, "")` up to the next
/// prefix in order (`tea` to `teb`), since keys sort as their strings do.
pub fn prefix_range(prefix: &str) -> (String, String) {
    let mut end: Vec<char> = prefix.chars().collect();
    match end.last_mut() {
        Some(last) => {
            *last = char::from_u32(*last as u32 + 1).unwrap_or(char::MAX)
        }
        None => end.push(char::MAX),
    }
    (prefix.to_string(), end.into_iter().collect())
}
// ANCHOR_END: words

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_are_lower_case_and_split_at_anything_else() {
        let found = words("Brown Betty teapot, four cups (6)");
        let expected = ["betty", "brown", "cups", "four", "teapot"];
        assert_eq!(found.into_iter().collect::<Vec<_>>(), expected);
    }

    #[test]
    fn a_prefix_covers_the_words_that_start_with_it() {
        let (from, to) = prefix_range("tea");
        assert_eq!((from.as_str(), to.as_str()), ("tea", "teb"));
        for word in ["tea", "teapot", "teaspoon"] {
            assert!(from.as_str() <= word && word < to.as_str());
        }
        assert!("teb" >= to.as_str() && "te" < from.as_str());
    }
}
