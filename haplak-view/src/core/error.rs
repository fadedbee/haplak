//! Error pages and error reports: which responses get a page, what it says,
//! and how a report reads in the journal.

/// Whether a response gets the error page: a 4xx or 5xx with nothing to
/// show (no `Content-Type`, and an empty body).  One with a body already
/// says what's wrong (a refusal's page, `/up`'s reason).
pub fn wants_page(status: u16, has_content_type: bool, body_len: Option<u64>) -> bool {
    (400..600).contains(&status) && !has_content_type && body_len == Some(0)
}

/// The catalogue key for what the page says about `status`.
pub fn status_message(status: u16) -> &'static str {
    match status {
        400 => "view-error-bad-request",
        401 | 403 => "view-error-forbidden",
        404 | 410 => "view-error-not-found",
        405 => "view-error-method",
        413 => "view-error-too-large",
        429 => "view-error-too-many",
        503 => "view-error-unavailable",
        500..=599 => "view-error-server",
        _ => "view-error-other",
    }
}

/// A panic, caught.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Panic {
    /// What it said.
    pub message: String,
    /// `file:line:column`, if known.
    pub location: Option<String>,
    /// Empty if none was captured.
    pub backtrace: String,
}

/// What a panic's payload (a `&str` or a `String`, usually) says.
pub fn payload_message(payload: &(dyn std::any::Any + Send)) -> String {
    payload.downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| payload.downcast_ref::<String>().cloned()).unwrap_or_else(|| "a panic without a message".into())
}

/// What went wrong, and where: what an `ErrorReporter` is given.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub panic: Panic,
    /// The request's path (never its query, which may carry a token).
    pub path: Option<String>,
    /// The route matched (`/accounts/{number}`), or the live view's.
    pub route: Option<String>,
    /// Who was logged in, as the app's `Live::who` says.
    pub user: Option<String>,
}

impl Report {
    /// The journal's lines, each starting `tag: `, so they can be found.
    pub fn journal(&self, tag: &str) -> String {
        let p = &self.panic;
        let mut out = match &p.location {
            Some(at) => format!("{tag}: panicked at {at}: {}", p.message),
            None => format!("{tag}: panicked: {}", p.message),
        };
        let field = |name: &str, v: &Option<String>| v.as_ref().map(|v| format!("\n{tag}:   {name} {v}")).unwrap_or_default();
        out += &field("path", &self.path);
        out += &field("route", &self.route);
        out += &field("user", &self.user);
        for line in p.backtrace.lines().filter(|l| !l.trim().is_empty()) {
            out += &format!("\n{tag}:   | {line}");
        }
        out
    }

    /// The same panic, wherever it happened: the message's first line and
    /// the location (for limiting how often one is sent on, say).
    pub fn signature(&self) -> String {
        format!("{} at {}", self.panic.message.lines().next().unwrap_or(""), self.panic.location.as_deref().unwrap_or("?"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_bodiless_errors_get_the_page() {
        assert!(wants_page(404, false, Some(0)));
        assert!(wants_page(500, false, Some(0)));
        assert!(!wants_page(404, true, Some(0)), "it has a type");
        assert!(!wants_page(503, false, Some(12)), "it says why");
        assert!(!wants_page(503, false, None), "a stream may say why");
        assert!(!wants_page(303, false, Some(0)) && !wants_page(200, false, Some(0)));
    }

    #[test]
    fn each_status_says_something() {
        assert_eq!(status_message(404), "view-error-not-found");
        assert_eq!(status_message(502), "view-error-server");
        assert_eq!(status_message(503), "view-error-unavailable");
        assert_eq!(status_message(418), "view-error-other");
    }

    #[test]
    fn a_report_in_the_journal() {
        let r = Report {
            panic: Panic { message: "boom".into(), location: Some("src/a.rs:1:2".into()), backtrace: "0: main\n\n1: start\n".into() },
            path: Some("/accounts/1".into()),
            route: Some("/accounts/{number}".into()),
            user: None,
        };
        assert_eq!(r.journal("bank n1"), "bank n1: panicked at src/a.rs:1:2: boom\nbank n1:   path /accounts/1\nbank n1:   route /accounts/{number}\nbank n1:   | 0: main\nbank n1:   | 1: start");
        assert_eq!(r.signature(), "boom at src/a.rs:1:2");
        assert_eq!(Report::default().journal("x"), "x: panicked: ");
        assert_eq!(payload_message(&"a"), "a");
        assert_eq!(payload_message(&String::from("b")), "b");
        assert_eq!(payload_message(&1), "a panic without a message");
    }
}
