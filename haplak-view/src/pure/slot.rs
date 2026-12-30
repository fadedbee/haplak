//! Slots: named blocks that a component is given, as `<:col :let={row} label="Name">` in its tag.

use super::rendered::Rendered;

/// One of a component's named blocks. Its field is a `Vec<Slot<'a, T>>`, as a tag may give
/// several, where `T` is what the component passes to each (`()` for nothing):
///
/// ```ignore
/// #[derive(Template)]
/// #[template("table.heex")]
/// struct Table<'a, T> {
///     rows: &'a [T],
///     col: Vec<Slot<'a, T>>,
/// }
/// ```
///
/// ```html
/// <tr :for={row <- @rows}><td :for={col <- @col}>{col.render(row)}</td></tr>
/// ```
pub struct Slot<'a, T: ?Sized = ()> {
    attrs: Vec<(&'static str, String)>,
    block: Box<dyn Fn(&T) -> Rendered + 'a>,
}

impl<'a, T: ?Sized> Slot<'a, T> {
    /// What a template makes of `<:name attr="value">block</:name>`.
    pub fn new(attrs: Vec<(&'static str, String)>, block: impl Fn(&T) -> Rendered + 'a) -> Self {
        Slot { attrs, block: Box::new(block) }
    }

    /// The block, given `value` for its `:let`.
    pub fn render(&self, value: &T) -> Rendered {
        (self.block)(value)
    }

    /// The text of one of the slot's attributes (`label="Name"`), or `""`.
    pub fn attr(&self, name: &str) -> &str {
        self.attrs.iter().find(|(n, _)| *n == name).map_or("", |(_, v)| v)
    }
}
