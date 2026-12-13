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

    /// Back to empty, after the form's action has been done.
    pub fn reset(&mut self) {
        *self = Form::new();
    }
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
}
