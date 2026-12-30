//! Commands that the browser runs by itself, with no round trip to the server and no JavaScript
//! of the app's own: menus, dialogs, transitions and focus (Phoenix's `JS`).
//!
//! ```
//! use haplak_view::js;
//!
//! // <button phx-click={js::toggle("#menu")}>
//! let menu = js::toggle("#menu");
//! // <button phx-click={js::hide("#dialog").pop_focus().push("closed")}>
//! let close = js::hide("#dialog").pop_focus().push("closed");
//! assert_eq!(menu.to_string(), r##"[["toggle",{"to":"#menu"}]]"##);
//! assert_eq!(close.to_string(), r##"[["hide",{"to":"#dialog"}],["pop_focus",{}],["push",{"event":"closed"}]]"##);
//! ```
//!
//! Commands run in turn. What they change stays as the page is rendered again.

use super::html::AttrValue;
use super::rendered::Dynamic;
use serde_json::{Value, json};

/// Some commands, as the value of `phx-click` or any other `phx-` event's attribute.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Js(Vec<(&'static str, Value)>);

/// Which elements a command is for: a CSS selector (`"#menu"`), or [`this`], [`inner`] or
/// [`closest`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum To {
    This,
    Selector(String),
    Inner(String),
    Closest(String),
}

impl From<&str> for To {
    fn from(selector: &str) -> To {
        To::Selector(selector.into())
    }
}

impl From<String> for To {
    fn from(selector: String) -> To {
        To::Selector(selector)
    }
}

impl From<&String> for To {
    fn from(selector: &String) -> To {
        To::Selector(selector.clone())
    }
}

/// The element with the event.
pub fn this() -> To {
    To::This
}

/// The elements within the one with the event that match `selector`.
pub fn inner(selector: &str) -> To {
    To::Inner(selector.into())
}

/// The closest element around the one with the event that matches `selector`.
pub fn closest(selector: &str) -> To {
    To::Closest(selector.into())
}

fn words(names: &str) -> Vec<&str> {
    names.split_whitespace().collect()
}

impl Js {
    /// No commands, to add to.
    pub fn new() -> Js {
        Js::default()
    }

    fn command(mut self, kind: &'static str, to: To, mut args: Value) -> Js {
        match to {
            To::This => {}
            To::Selector(s) => args["to"] = json!(s),
            To::Inner(s) => args["to"] = json!({"inner": s}),
            To::Closest(s) => args["to"] = json!({"closest": s}),
        }
        self.0.push((kind, args));
        self
    }

    /// Sets an option of the last command.
    fn option(mut self, name: &str, value: Value) -> Js {
        if let Some((_, args)) = self.0.last_mut() {
            args[name] = value;
        }
        self
    }

    /// Shows the elements.
    pub fn show(self, to: impl Into<To>) -> Js {
        self.command("show", to.into(), json!({}))
    }

    /// Hides the elements.
    pub fn hide(self, to: impl Into<To>) -> Js {
        self.command("hide", to.into(), json!({}))
    }

    /// Shows the elements if they're hidden, and hides them if they're shown. Its [`with_transition`](Js::with_transition) is for showing them, and [`with_leaving`](Js::with_leaving) for hiding them.
    pub fn toggle(self, to: impl Into<To>) -> Js {
        self.command("toggle", to.into(), json!({}))
    }

    /// Adds classes (`names`, with spaces between).
    pub fn add_class(self, names: &str, to: impl Into<To>) -> Js {
        self.command("add_class", to.into(), json!({"names": words(names)}))
    }

    /// Takes classes away.
    pub fn remove_class(self, names: &str, to: impl Into<To>) -> Js {
        self.command("remove_class", to.into(), json!({"names": words(names)}))
    }

    /// Adds each class if it isn't there, and takes it away if it is.
    pub fn toggle_class(self, names: &str, to: impl Into<To>) -> Js {
        self.command("toggle_class", to.into(), json!({"names": words(names)}))
    }

    /// Sets an attribute (`aria-expanded`, say), and keeps it as the page changes.
    pub fn set_attribute(self, name: &str, value: &str, to: impl Into<To>) -> Js {
        self.command("set_attr", to.into(), json!({"attr": [name, value]}))
    }

    /// Takes an attribute away.
    pub fn remove_attribute(self, name: &str, to: impl Into<To>) -> Js {
        self.command("remove_attr", to.into(), json!({"attr": name}))
    }

    /// Changes an attribute between two values.
    pub fn toggle_attribute(self, name: &str, on: &str, off: &str, to: impl Into<To>) -> Js {
        self.command("toggle_attr", to.into(), json!({"attr": [name, on, off]}))
    }

    /// Leaves these attributes as the browser has them, whatever the page's render says (`open`, on a `<details>`, say). Put it in `phx-mounted`.
    pub fn ignore_attributes(self, names: &[&str], to: impl Into<To>) -> Js {
        self.command("ignore_attrs", to.into(), json!({"attrs": names}))
    }

    /// Plays a transition: the classes `during`, for its [`time`](Js::time).
    pub fn transition(self, during: &str, to: impl Into<To>) -> Js {
        self.command("transition", to.into(), json!({"transition": [words(during), [], []]}))
    }

    /// Focuses the element.
    pub fn focus(self, to: impl Into<To>) -> Js {
        self.command("focus", to.into(), json!({}))
    }

    /// Focuses the first thing in the element that can be.
    pub fn focus_first(self, to: impl Into<To>) -> Js {
        self.command("focus_first", to.into(), json!({}))
    }

    /// Remembers the element (the one with the event, for [`this`]), for [`pop_focus`](Js::pop_focus) to focus: before a dialog opens, say.
    pub fn push_focus(self, to: impl Into<To>) -> Js {
        self.command("push_focus", to.into(), json!({}))
    }

    /// Focuses what [`push_focus`](Js::push_focus) last remembered.
    pub fn pop_focus(self) -> Js {
        self.command("pop_focus", To::This, json!({}))
    }

    /// Sends the event, as `phx-click="event"` does: see [`value`](Js::value), [`target`](Js::target), [`loading`](Js::loading) and [`page_loading`](Js::page_loading).
    pub fn push(self, event: &str) -> Js {
        self.command("push", To::This, json!({"event": event}))
    }

    /// Goes to another live page, as `<.navigate>` does. See [`replace`](Js::replace).
    pub fn navigate(self, href: &str) -> Js {
        self.command("navigate", To::This, json!({"href": href}))
    }

    /// Changes this page's URL, as `<.patch>` does. See [`replace`](Js::replace).
    pub fn patch(self, href: &str) -> Js {
        self.command("patch", To::This, json!({"href": href}))
    }

    /// Sends the elements a DOM event, for the app's own JavaScript: see [`detail`](Js::detail).
    pub fn dispatch(self, event: &str, to: impl Into<To>) -> Js {
        self.command("dispatch", to.into(), json!({"event": event}))
    }

    /// Runs the commands that the elements hold in an attribute (`data-cancel`, say).
    pub fn exec(self, attribute: &str, to: impl Into<To>) -> Js {
        self.command("exec", to.into(), json!({"attr": attribute}))
    }

    /// And then `others`.
    pub fn and(mut self, others: Js) -> Js {
        self.0.extend(others.0);
        self
    }

    /// The last command's transition: the classes `during` it, those it starts `from`, and those
    /// it goes `to` (for showing the elements, if it's [`toggle`](Js::toggle)). It lasts for
    /// its [`time`](Js::time).
    pub fn with_transition(self, during: &str, from: &str, to: &str) -> Js {
        let toggles = self.0.last().is_some_and(|(kind, _)| *kind == "toggle");
        self.option(if toggles { "ins" } else { "transition" }, json!([words(during), words(from), words(to)]))
    }

    /// As [`with_transition`](Js::with_transition), for when [`toggle`](Js::toggle) hides the
    /// elements.
    pub fn with_leaving(self, during: &str, from: &str, to: &str) -> Js {
        self.option("outs", json!([words(during), words(from), words(to)]))
    }

    /// How long the last command's transition lasts, in milliseconds (200, if not said). Make
    /// it the same as the CSS's.
    pub fn time(self, ms: u32) -> Js {
        self.option("time", json!(ms))
    }

    /// Lets the page change while the last command's transition plays.
    pub fn not_blocking(self) -> Js {
        self.option("blocking", json!(false))
    }

    /// The CSS `display` that [`show`](Js::show) or [`toggle`](Js::toggle) gives the elements
    /// (`"flex"`), if not `block`.
    pub fn display(self, display: &str) -> Js {
        self.option("display", json!(display))
    }

    /// A value that [`push`](Js::push) sends with its event, for `params.value(name)`.
    pub fn value(mut self, name: &str, value: impl Into<Value>) -> Js {
        if let Some((_, args)) = self.0.last_mut() {
            args["value"][name] = value.into();
        }
        self
    }

    /// Where [`push`](Js::push) sends its event: to a stateful component (`@myself`), or to the
    /// one that a selector's element is in.
    pub fn target(self, target: impl Into<Target>) -> Js {
        match target.into().0 {
            Some(t) => self.option("target", t),
            None => self,
        }
    }

    /// The elements that have `phx-click-loading` until [`push`](Js::push) is answered, as the
    /// one with the event does.
    pub fn loading(self, selector: &str) -> Js {
        self.option("loading", json!(selector))
    }

    /// Shows the page as loading until [`push`](Js::push) is answered.
    pub fn page_loading(self) -> Js {
        self.option("page_loading", json!(true))
    }

    /// Has [`navigate`](Js::navigate) or [`patch`](Js::patch) replace this page in the browser's
    /// history.
    pub fn replace(self) -> Js {
        self.option("replace", json!(true))
    }

    /// The `detail` of [`dispatch`](Js::dispatch)'s event.
    pub fn detail(self, detail: Value) -> Js {
        self.option("detail", detail)
    }
}

/// Where a pushed event goes: see [`Js::target`].
pub struct Target(Option<Value>);

impl From<&str> for Target {
    fn from(selector: &str) -> Target {
        Target(Some(json!(selector)))
    }
}

impl From<Myself> for Target {
    fn from(m: Myself) -> Target {
        Target(m.0.map(|n| json!(n)))
    }
}

/// What `@myself` is in a template: the stateful component it's in, for `phx-target={@myself}`.
/// In a page's own template it's nothing, and the attribute is left out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Myself(pub(crate) Option<u64>);

impl AttrValue for Myself {
    fn attr(&self, name: &str) -> Dynamic {
        self.0.attr(name)
    }
}

impl std::fmt::Display for Js {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", json!(self.0))
    }
}

/// No commands leave the attribute out.
impl AttrValue for Js {
    fn attr(&self, name: &str) -> Dynamic {
        (!self.0.is_empty()).then(|| self.to_string()).attr(name)
    }
}

/// Shows the elements.
pub fn show(to: impl Into<To>) -> Js {
    Js::new().show(to)
}

/// Hides the elements.
pub fn hide(to: impl Into<To>) -> Js {
    Js::new().hide(to)
}

/// Shows the elements if they're hidden, and hides them if they're shown. Its [`with_transition`](Js::with_transition) is for showing them, and [`with_leaving`](Js::with_leaving) for hiding them.
pub fn toggle(to: impl Into<To>) -> Js {
    Js::new().toggle(to)
}

/// Adds classes (`names`, with spaces between).
pub fn add_class(names: &str, to: impl Into<To>) -> Js {
    Js::new().add_class(names, to)
}

/// Takes classes away.
pub fn remove_class(names: &str, to: impl Into<To>) -> Js {
    Js::new().remove_class(names, to)
}

/// Adds each class if it isn't there, and takes it away if it is.
pub fn toggle_class(names: &str, to: impl Into<To>) -> Js {
    Js::new().toggle_class(names, to)
}

/// Sets an attribute (`aria-expanded`, say), and keeps it as the page changes.
pub fn set_attribute(name: &str, value: &str, to: impl Into<To>) -> Js {
    Js::new().set_attribute(name, value, to)
}

/// Takes an attribute away.
pub fn remove_attribute(name: &str, to: impl Into<To>) -> Js {
    Js::new().remove_attribute(name, to)
}

/// Changes an attribute between two values.
pub fn toggle_attribute(name: &str, on: &str, off: &str, to: impl Into<To>) -> Js {
    Js::new().toggle_attribute(name, on, off, to)
}

/// Leaves these attributes as the browser has them, whatever the page's render says (`open`, on a `<details>`, say). Put it in `phx-mounted`.
pub fn ignore_attributes(names: &[&str], to: impl Into<To>) -> Js {
    Js::new().ignore_attributes(names, to)
}

/// Plays a transition: the classes `during`, for its [`time`](Js::time).
pub fn transition(during: &str, to: impl Into<To>) -> Js {
    Js::new().transition(during, to)
}

/// Focuses the element.
pub fn focus(to: impl Into<To>) -> Js {
    Js::new().focus(to)
}

/// Focuses the first thing in the element that can be.
pub fn focus_first(to: impl Into<To>) -> Js {
    Js::new().focus_first(to)
}

/// Remembers the element (the one with the event, for [`this`]), for [`pop_focus`](Js::pop_focus) to focus: before a dialog opens, say.
pub fn push_focus(to: impl Into<To>) -> Js {
    Js::new().push_focus(to)
}

/// Focuses what [`push_focus`](Js::push_focus) last remembered.
pub fn pop_focus() -> Js {
    Js::new().pop_focus()
}

/// Sends the event, as `phx-click="event"` does: see [`value`](Js::value), [`target`](Js::target), [`loading`](Js::loading) and [`page_loading`](Js::page_loading).
pub fn push(event: &str) -> Js {
    Js::new().push(event)
}

/// Goes to another live page, as `<.navigate>` does. See [`replace`](Js::replace).
pub fn navigate(href: &str) -> Js {
    Js::new().navigate(href)
}

/// Changes this page's URL, as `<.patch>` does. See [`replace`](Js::replace).
pub fn patch(href: &str) -> Js {
    Js::new().patch(href)
}

/// Sends the elements a DOM event, for the app's own JavaScript: see [`detail`](Js::detail).
pub fn dispatch(event: &str, to: impl Into<To>) -> Js {
    Js::new().dispatch(event, to)
}

/// Runs the commands that the elements hold in an attribute (`data-cancel`, say).
pub fn exec(attribute: &str, to: impl Into<To>) -> Js {
    Js::new().exec(attribute, to)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_are_written_as_the_client_reads_them() {
        let js = show("#box").with_transition("fade", "from-0", "to-100").time(300).display("flex").focus_first("#box");
        assert_eq!(js.to_string(), r##"[["show",{"display":"flex","time":300,"to":"#box","transition":[["fade"],["from-0"],["to-100"]]}],["focus_first",{"to":"#box"}]]"##);
        let js = toggle(inner(".more")).with_transition("in", "", "").with_leaving("out", "", "").not_blocking();
        assert_eq!(js.to_string(), r##"[["toggle",{"blocking":false,"ins":[["in"],[],[]],"outs":[["out"],[],[]],"to":{"inner":".more"}}]]"##);
        let js = push("add").value("id", 7).value("name", "Tea").target(Myself(Some(3))).loading("#list").page_loading();
        assert_eq!(js.to_string(), r##"[["push",{"event":"add","loading":"#list","page_loading":true,"target":3,"value":{"id":7,"name":"Tea"}}]]"##);
        let js = toggle_class("open wide", closest("li")).toggle_attribute("aria-expanded", "true", "false", this()).and(patch("/a").replace());
        assert_eq!(
            js.to_string(),
            r##"[["toggle_class",{"names":["open","wide"],"to":{"closest":"li"}}],["toggle_attr",{"attr":["aria-expanded","true","false"]}],["patch",{"href":"/a","replace":true}]]"##
        );
    }

    #[test]
    fn as_an_attribute_they_are_escaped_and_none_leave_it_out() {
        assert_eq!(pop_focus().attr("phx-click"), Dynamic::Text(" phx-click=\"[[&quot;pop_focus&quot;,{}]]\"".into()));
        assert_eq!(Js::new().attr("phx-click"), Dynamic::Text(String::new()));
        assert_eq!((Myself(Some(2)).attr("phx-target"), Myself(None).attr("phx-target")), (Dynamic::Text(" phx-target=\"2\"".into()), Dynamic::Text(String::new())));
    }
}
