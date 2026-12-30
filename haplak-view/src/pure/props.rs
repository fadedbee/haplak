//! What a component's tag is compiled to: its template's struct is built field by field
//! (`Card::__props().title("Hello").__build()`), so that a tag may leave out the fields that have
//! a default, and one that leaves out another doesn't build. `#[derive(Template)]` and
//! `#[derive(Component)]` write each struct's builder.

use super::html::{AttrValue, Attrs};

/// Whether a field has been given.
#[doc(hidden)]
pub struct Given<const YES: bool>;

/// A component with a field for the attributes it doesn't name (`rest: Attrs`).
#[doc(hidden)]
#[diagnostic::on_unimplemented(
    message = "this component has no field for this attribute",
    label = "neither a field of this name, nor `rest: Attrs`",
    note = "a component with a field `rest: haplak::Attrs` takes any attribute, and puts them on an element of its template with `{{@rest}}`"
)]
pub trait TakesAttrs {
    fn __rest(&mut self) -> &mut Attrs;
}

macro_rules! global_attrs {
    ($($name:ident = $html:literal),* $(,)?) => {
        /// The attributes that HTML's elements have, for a component without a field of the name
        /// (one with a field uses that).
        #[doc(hidden)]
        pub trait GlobalAttrs: Sized {
            $(fn $name(self, value: impl AttrValue) -> Self where Self: TakesAttrs {
                self.__attr($html, value)
            })*

            /// An attribute whose name isn't one that a field could have (`phx-click`).
            fn __attr(mut self, name: &str, value: impl AttrValue) -> Self where Self: TakesAttrs {
                self.__rest().push(name, &value);
                self
            }

            /// `{@rest}`, passed on.
            fn __attrs(mut self, attrs: &Attrs) -> Self where Self: TakesAttrs {
                self.__rest().extend(attrs);
                self
            }
        }
    };
}

// (haplak-view-macros has the same list, as `GLOBAL`.)
global_attrs!(
    id = "id", class = "class", style = "style", title = "title", role = "role", hidden = "hidden", tabindex = "tabindex", lang = "lang", dir = "dir",
    draggable = "draggable", href = "href", target = "target", rel = "rel", download = "download", src = "src", alt = "alt", width = "width", height = "height",
    name = "name", value = "value", placeholder = "placeholder", disabled = "disabled", required = "required", readonly = "readonly", checked = "checked",
    selected = "selected", autofocus = "autofocus", autocomplete = "autocomplete", inputmode = "inputmode", min = "min", max = "max", step = "step",
    pattern = "pattern", minlength = "minlength", maxlength = "maxlength", multiple = "multiple", rows = "rows", cols = "cols", colspan = "colspan", rowspan = "rowspan",
    form = "form", action = "action", method = "method", open = "open",
);

impl<T> GlobalAttrs for T {}
