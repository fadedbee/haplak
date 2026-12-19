//! What the data page is asked for, from its address, and the addresses it links to.

use haplak_db::core::console::List;
use haplak_view::Params;
use haplak_view::core::params::{encode, encode_segment};

/// Where the list of tables is; each has its own page under it.
pub const PATH: &str = "/admin/data";

/// How many rows a page shows at first, and how many more each time.
pub const PAGE: usize = 25;

/// The most rows it will show at once.
pub const MOST: usize = 500;

/// What a table's page shows: one row, or some rows in the order of a key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asked {
    pub model: String,
    /// One row's key, as the console types it.
    pub key: Option<String>,
    /// The index, for another order than the primary key's.
    pub by: Option<String>,
    /// The keys, as the console types a range; empty for all.
    pub range: String,
    /// From the first, rather than the last (the newest, for a serial key).
    pub first: bool,
    pub shown: usize,
}

impl Asked {
    /// A table's newest rows.
    pub fn table(model: &str) -> Asked {
        Asked { model: model.into(), key: None, by: None, range: String::new(), first: false, shown: PAGE }
    }

    /// One row.
    pub fn row(model: &str, key: &str) -> Asked {
        Asked { key: Some(key.into()), ..Asked::table(model) }
    }

    /// The rows with `key` in index `by`.
    pub fn with(model: &str, by: &str, key: &str) -> Asked {
        Asked { by: Some(by.into()), range: key.into(), ..Asked::table(model) }
    }

    /// From the page's address.
    pub fn from_params(params: &Params) -> Asked {
        let given = |name: &str| Some(params.value(name).trim()).filter(|v| !v.is_empty()).map(String::from);
        Asked {
            model: params.value("model").into(),
            key: given("key"),
            by: given("by"),
            range: given("range").unwrap_or_default(),
            first: params.value("from") == "first",
            shown: params.value("shown").parse().unwrap_or(PAGE).clamp(PAGE, MOST),
        }
    }

    /// The page's address.
    pub fn path(&self) -> String {
        let mut path = format!("{PATH}/{}", encode_segment(&self.model));
        let shown = (self.shown != PAGE).then(|| self.shown.to_string());
        let given = [
            ("key", self.key.as_deref()),
            ("by", self.by.as_deref()),
            ("range", Some(self.range.as_str()).filter(|r| !r.is_empty())),
            ("from", self.first.then_some("first")),
            ("shown", shown.as_deref()),
        ];
        for (i, (name, value)) in given.iter().filter_map(|(n, v)| v.map(|v| (n, v))).enumerate() {
            path += &format!("{}{name}={}", if i == 0 { '?' } else { '&' }, encode(value));
        }
        path
    }

    /// The same with a page more, unless it shows as many as it will.
    pub fn more(&self) -> Option<Asked> {
        (self.shown < MOST).then(|| Asked { shown: (self.shown + PAGE).min(MOST), ..self.clone() })
    }

    /// As the console is asked it.
    pub fn list(&self) -> List {
        let range = if self.range.is_empty() { "..".into() } else { self.range.clone() };
        List { model: self.model.clone(), last: !self.first, limit: Some(self.shown), index: self.by.clone(), range }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_says_what_is_asked_for() {
        let read = |path: &str| {
            let (path, query) = path.split_once('?').unwrap_or((path, ""));
            let mut params = Params::from_urlencoded(query);
            params.insert("model", haplak_view::core::params::decode(path.strip_prefix("/admin/data/").unwrap()));
            Asked::from_params(&params)
        };
        let asked = [
            Asked::table("Order"),
            Asked::row("Product", r#""a cosy, red & blue""#),
            Asked { first: true, shown: 75, ..Asked::with("Order", "customer_placed_at", "1,2026-01-01..") },
        ];
        for a in asked {
            assert_eq!(read(&a.path()), a, "{}", a.path());
        }
        assert_eq!(Asked::table("Order").path(), "/admin/data/Order");
        assert_eq!(Asked::row("Order", "7").path(), "/admin/data/Order?key=7");
    }

    #[test]
    fn a_page_shows_no_more_than_it_may() {
        let mut a = Asked::from_params(&Params::from_urlencoded("shown=9999999&range=+"));
        assert_eq!((a.shown, a.more()), (MOST, None));
        assert_eq!(a.list().range, "..", "spaces are no range");
        a.shown = MOST - 1;
        assert_eq!(a.more().unwrap().shown, MOST);
    }
}
