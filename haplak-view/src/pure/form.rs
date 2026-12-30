//! A live form's state, as LiveView keeps it: the values typed so far
//! (from `phx-change`), errors by field, shown only once the user has
//! touched that field or submitted, and a problem with the whole form.

use super::params::Params;
use haplak_message::Message;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Form {
    values: Params,
    used: BTreeSet<String>,
    submitted: bool,
    errors: BTreeMap<String, Message>,
    problem: Option<Message>,
    /// The name of the form's item that this is (`lines[0]`), if it's one, and its index.
    item: Option<(String, usize)>,
}

impl Form {
    pub fn new() -> Self {
        Form::default()
    }

    /// A form starting with these values.
    pub fn with(values: &[(&str, &str)]) -> Self {
        let mut f = Form::new();
        for (k, v) in values {
            f.values.insert(*k, *v);
        }
        f
    }

    /// Takes a `phx-change` (`submit` false) or `phx-submit` (`submit`
    /// true) event's parameters.  Field errors are cleared, to be worked
    /// out again from the new values.  The problem stays until the next
    /// submit, as it is about the last submit (a refused login, say), and
    /// browsers send change events unasked (a password manager filling in
    /// a field, a field losing focus).
    pub fn update(&mut self, params: &Params, submit: bool) {
        for (k, v) in params.fields().0 {
            if params.used(&k) || submit {
                self.used.insert(k.clone());
            }
            self.values.insert(k, v);
        }
        self.submitted |= submit;
        self.errors.clear();
        if submit {
            self.problem = None;
        }
    }

    pub fn value(&self, name: &str) -> &str {
        self.values.value(name)
    }

    /// The trimmed value.
    pub fn trimmed(&self, name: &str) -> &str {
        self.value(name).trim()
    }

    pub fn set_value(&mut self, name: &str, value: &str) {
        self.values.insert(name, value);
    }

    pub fn set_error(&mut self, name: &str, message: Message) {
        self.errors.insert(name.to_string(), message);
    }

    /// The error for `name`, once the user has touched it or submitted.
    pub fn error(&self, name: &str) -> Option<&Message> {
        (self.submitted || self.used.contains(name)).then(|| self.errors.get(name)).flatten()
    }

    pub fn has_errors(&self) -> bool {
        !self.errors.is_empty()
    }

    /// A problem with the whole form, such as the store refusing it.
    pub fn set_problem(&mut self, message: Message) {
        self.problem = Some(message);
    }

    pub fn problem(&self) -> Option<&Message> {
        self.problem.as_ref()
    }

    /// The name an input has for its value to come back as `name`: the same, but in an
    /// [item](Self::items), `lines[0][name]`. (`<.input>` does this itself.)
    pub fn input_name(&self, name: &str) -> String {
        match &self.item {
            Some((item, _)) => {
                let (head, tail) = name.split_at(name.find('[').unwrap_or(name.len()));
                format!("{item}[{head}]{tail}")
            }
            None => name.to_string(),
        }
    }

    /// The items of the list `name` (the lines of an order, say), each a form of its own, which
    /// `<.inputs_for :let={line} form={@form} name="lines">` shows.
    pub fn items(&self, name: &str) -> Vec<Form> {
        let indexes: BTreeSet<usize> = self.values.0.keys().filter_map(|k| Some(item_field(name, k)?.0)).collect();
        indexes.into_iter().map(|i| self.item(name, i)).collect()
    }

    fn item(&self, name: &str, index: usize) -> Form {
        let own = |k: &String| item_field(name, k).filter(|(i, _)| *i == index).map(|(_, field)| field);
        Form {
            values: Params(self.values.0.iter().filter_map(|(k, v)| Some((own(k)?, v.clone()))).collect()),
            used: self.used.iter().filter_map(own).collect(),
            submitted: self.submitted,
            errors: self.errors.iter().filter_map(|(k, m)| Some((own(k)?, m.clone()))).collect(),
            problem: None,
            item: Some((self.input_name(&format!("{name}[{index}]")), index)),
        }
    }

    /// Which of its form's items this is: what a "remove" button has, to give to
    /// [`remove_item`](Self::remove_item). (Items keep theirs as others go.)
    pub fn index(&self) -> usize {
        self.item.as_ref().map_or(0, |(_, i)| *i)
    }

    /// Runs `check` on each item of the list `name`, keeping the errors and values it sets: with
    /// a `#[derive(FormData)]` type, `form.each_item("lines", Line::from_form)`, which gives
    /// `None` for each that has an error.
    pub fn each_item<T>(&mut self, name: &str, mut check: impl FnMut(&mut Form) -> T) -> Vec<T> {
        let mut out = Vec::new();
        for mut item in self.items(name) {
            out.push(check(&mut item));
            let full = |field: &str| {
                let (head, tail) = field.split_at(field.find('[').unwrap_or(field.len()));
                format!("{name}[{}][{head}]{tail}", item.index())
            };
            self.errors.extend(item.errors.iter().map(|(f, m)| (full(f), m.clone())));
            self.values.0.extend(item.values.0.iter().map(|(f, v)| (full(f), v.clone())));
        }
        out
    }

    /// Adds an empty item to the end of the list `name`: its index.
    pub fn add_item(&mut self, name: &str) -> usize {
        let index = self.items(name).last().map_or(0, |i| i.index() + 1);
        self.values.insert(format!("{name}[{index}][_index]"), index.to_string());
        index
    }

    pub fn remove_item(&mut self, name: &str, index: usize) {
        let gone = |k: &String| item_field(name, k).is_some_and(|(i, _)| i == index);
        self.values.0.retain(|k, _| !gone(k));
        self.used.retain(|k| !gone(k));
        self.errors.retain(|k, _| !gone(k));
    }

    /// Back to empty, after the form's action has been done.
    pub fn reset(&mut self) {
        *self = Form::new();
    }
}

/// `lines[0][qty]`, as a field of the list `lines`: `(0, "qty")`.
fn item_field(list: &str, key: &str) -> Option<(usize, String)> {
    let (index, field) = key.strip_prefix(list)?.strip_prefix('[')?.split_once("][")?;
    let (head, tail) = field.split_once(']')?;
    Some((index.parse().ok()?, format!("{head}{tail}")))
}

/// A page's live forms, by key (a form's name, or one per list entry,
/// such as `reverse:ENTRY`).  A form not yet touched reads as empty.
#[derive(Debug, Clone, Default)]
pub struct Forms(BTreeMap<String, Form>);

static EMPTY: LazyLock<Form> = LazyLock::new(Form::new);

impl Forms {
    pub fn new() -> Self {
        Forms::default()
    }

    /// The form, or an empty one.
    pub fn get(&self, key: &str) -> &Form {
        self.0.get(key).unwrap_or(&EMPTY)
    }

    /// The form, made empty if it is not there yet.
    pub fn get_mut(&mut self, key: &str) -> &mut Form {
        self.0.entry(key.to_string()).or_default()
    }

    pub fn insert(&mut self, key: &str, form: Form) {
        self.0.insert(key.to_string(), form);
    }

    /// Back to empty (after its action has been done).
    pub fn remove(&mut self, key: &str) {
        self.0.remove(key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(k: &str) -> Message {
        Message::new(k.to_string())
    }

    #[test]
    fn errors_show_once_a_field_is_touched_or_the_form_submitted() {
        let mut f = Form::with(&[("limit", "0.00")]);
        f.update(&Params::from_urlencoded("amount=x&_unused_memo=&memo="), false);
        f.set_error("amount", m("not an amount"));
        f.set_error("memo", m("too long"));
        assert_eq!(f.error("amount"), Some(&m("not an amount")));
        assert_eq!(f.error("memo"), None, "not touched yet");
        assert_eq!(f.value("limit"), "0.00");
        f.update(&Params::from_urlencoded("amount=x&memo="), true);
        assert!(!f.has_errors(), "worked out again");
        f.set_error("memo", m("too long"));
        assert_eq!(f.error("memo"), Some(&m("too long")));
        f.set_problem(m("refused"));
        f.update(&Params::from_urlencoded("amount=y&memo="), false);
        assert_eq!(f.problem(), Some(&m("refused")), "a change keeps the last submit's problem");
        f.update(&Params::from_urlencoded("amount=y&memo="), true);
        assert_eq!(f.problem(), None, "the next submit clears it");
        f.set_problem(m("refused"));
        f.reset();
        assert_eq!((f.value("amount"), f.problem()), ("", None));
    }

    #[test]
    fn forms_not_yet_touched_read_as_empty() {
        let mut forms = Forms::new();
        assert_eq!(forms.get("deposit"), &Form::new());
        forms.get_mut("deposit").set_value("amount", "5");
        assert_eq!(forms.get("deposit").value("amount"), "5");
        forms.remove("deposit");
        assert_eq!(forms.get("deposit").value("amount"), "");
    }

    #[test]
    fn a_form_s_items_are_forms_of_their_own() {
        let mut f = Form::with(&[("name", "Ann")]);
        assert!(f.items("lines").is_empty());
        assert_eq!((f.add_item("lines"), f.add_item("lines")), (0, 1));
        // As the client sends them: the second line's quantity isn't touched yet.
        let sent = "name=Ann&lines[0][_index]=0&lines[0][qty]=x&lines[1][_index]=1&lines[1][_unused_qty]=&lines[1][qty]=&lines[1][subs][3][a]=b&linesman=1";
        f.update(&Params::from_urlencoded(sent), false);
        let qtys = f.each_item("lines", |line| {
            let n = line.value("qty").parse::<u32>().ok();
            if n.is_none() {
                line.set_error("qty", Message::new("not a number"));
            }
            n
        });
        assert_eq!(qtys, [None, None]);
        let lines = f.items("lines");
        assert_eq!((lines[0].value("qty"), lines[0].input_name("qty"), lines[0].index()), ("x", "lines[0][qty]".into(), 0));
        assert!(lines[0].error("qty").is_some() && lines[1].error("qty").is_none(), "only what has been touched shows its error");
        assert!(f.has_errors());
        // Items may have items.
        let sub = &lines[1].items("subs")[0];
        assert_eq!((sub.value("a"), sub.input_name("a"), sub.index()), ("b", "lines[1][subs][3][a]".into(), 3));
        f.remove_item("lines", 0);
        assert_eq!(f.items("lines").iter().map(Form::index).collect::<Vec<_>>(), [1], "the rest keep their indexes");
        assert_eq!(f.add_item("lines"), 2);
        assert_eq!((f.value("name"), f.value("linesman")), ("Ann", "1"));
    }
}
