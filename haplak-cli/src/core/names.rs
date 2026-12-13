//! An app's name, in the forms its files use.

/// An app's name: its crate's name (`tea-shop`), its Rust name (`tea_shop`) and its name as
/// people read it (`Tea Shop`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Names {
    pub kebab: String,
    pub snake: String,
    pub title: String,
}

/// Names that would clash with Rust's or Cargo's, or with the framework's crates.
const RESERVED: &[&str] = &[
    "test",
    "std",
    "core",
    "alloc",
    "proc_macro",
    "self",
    "super",
    "crate",
    "build",
    "deps",
    "examples",
    "incremental",
    "haplak",
];

impl Names {
    /// The names for a crate called `name`, or why it can't be one: lower-case ASCII
    /// letters, digits, `-` and `_`, starting with a letter, as `cargo new` would have it.
    pub fn new(name: &str) -> Result<Names, String> {
        let first = name.chars().next().ok_or("an app needs a name")?;
        if !first.is_ascii_lowercase() {
            return Err(format!(
                "{name:?}: an app's name starts with a lower-case letter"
            ));
        }
        if let Some(c) = name
            .chars()
            .find(|c| !(c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '-' || *c == '_'))
        {
            return Err(format!(
                "{name:?}: an app's name has only lower-case letters, digits, - and _ (not {c:?})"
            ));
        }
        let snake = name.replace('-', "_");
        if RESERVED.contains(&snake.as_str()) || snake.starts_with("haplak_") {
            return Err(format!(
                "{name:?} is taken (by Rust, Cargo or Haplak): choose another name"
            ));
        }
        let title = snake
            .split('_')
            .filter(|w| !w.is_empty())
            .map(capitalised)
            .collect::<Vec<_>>()
            .join(" ");
        Ok(Names {
            kebab: name.to_string(),
            snake,
            title,
        })
    }
}

fn capitalised(word: &str) -> String {
    let mut chars = word.chars();
    chars
        .next()
        .map(|c| c.to_ascii_uppercase().to_string() + chars.as_str())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_has_three_forms() {
        assert_eq!(
            Names::new("tea-shop").unwrap(),
            Names {
                kebab: "tea-shop".into(),
                snake: "tea_shop".into(),
                title: "Tea Shop".into()
            }
        );
        assert_eq!(Names::new("shop").unwrap().title, "Shop");
        assert_eq!(Names::new("shop2").unwrap().snake, "shop2");
    }

    #[test]
    fn some_names_are_refused() {
        for bad in [
            "",
            "Shop",
            "2shop",
            "tea shop",
            "tea.shop",
            "test",
            "haplak",
            "haplak-shop",
            "core",
        ] {
            assert!(Names::new(bad).is_err(), "{bad:?}");
        }
    }
}
