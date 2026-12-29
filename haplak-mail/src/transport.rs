//! Where emails go: a mail server over SMTP ([`Smtp`]), the node's journal ([`Journal`],
//! when no server is configured), or memory ([`Memory`], for tests).

use crate::config::{MailConfig, Security};
pub use crate::pure::message::Outgoing;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Why an email didn't go.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SendError {
    pub error: String,
    /// Trying again won't help (an address the server refuses for good).
    pub permanent: bool,
}

/// Sends emails. `send` blocks; the worker calls it on its own thread.
pub trait Transport: Send + Sync + 'static {
    /// Sends `mail`: the server's id for it, if it gave one.
    fn send(&self, mail: &Outgoing) -> Result<Option<String>, SendError>;
}

/// A mail server, over SMTP (with STARTTLS, TLS, or neither), using lettre.
pub struct Smtp {
    transport: lettre::SmtpTransport,
}

impl Smtp {
    pub fn new(cfg: &MailConfig) -> Result<Smtp, String> {
        let host = cfg.smtp_host.as_deref().ok_or("mail: smtp_host is needed for SMTP")?;
        let builder = match cfg.smtp_security {
            Security::Tls => lettre::SmtpTransport::relay(host).map_err(|e| format!("mail: {host}: {e}"))?,
            Security::Starttls => lettre::SmtpTransport::starttls_relay(host).map_err(|e| format!("mail: {host}: {e}"))?,
            Security::None => lettre::SmtpTransport::builder_dangerous(host),
        };
        let mut builder = builder.port(cfg.port()).timeout(Some(Duration::from_secs(30)));
        if let Some(user) = &cfg.smtp_username {
            let password = match &cfg.smtp_password_file {
                Some(p) => std::fs::read_to_string(p).map_err(|e| format!("mail: reading {}: {e}", p.display()))?.trim_end().to_string(),
                None => return Err("mail: smtp_username needs smtp_password_file".into()),
            };
            builder = builder.credentials(lettre::transport::smtp::authentication::Credentials::new(user.clone(), password));
        }
        Ok(Smtp { transport: builder.build() })
    }
}

/// `mail` as a MIME message: text, or text and HTML as alternatives.
fn mime(mail: &Outgoing) -> Result<lettre::Message, SendError> {
    let bad = |what: &str, e: &dyn std::fmt::Display| SendError { error: format!("{what}: {e}"), permanent: true };
    let builder = lettre::Message::builder()
        .message_id(Some(mail.message_id.clone()))
        .from(mail.from.parse().map_err(|e| bad("from", &e))?)
        .to(mail.to.parse().map_err(|e| bad("to", &e))?)
        .subject(mail.subject.clone());
    let built = match &mail.html {
        Some(html) => builder.multipart(lettre::message::MultiPart::alternative_plain_html(mail.text.clone(), html.clone())),
        None => builder.header(lettre::message::header::ContentType::TEXT_PLAIN).body(mail.text.clone()),
    };
    built.map_err(|e| bad("message", &e))
}

impl Transport for Smtp {
    fn send(&self, mail: &Outgoing) -> Result<Option<String>, SendError> {
        use lettre::Transport as _;
        let message = mime(mail)?;
        match self.transport.send(&message) {
            Ok(r) => Ok(r.message().next().map(str::to_string)),
            Err(e) => Err(SendError { error: e.to_string(), permanent: e.is_permanent() }),
        }
    }
}

/// Writes a line about each email to standard error (the node's journal), and its text too if
/// asked: what a node without a mail server does.
pub struct Journal {
    /// Starts each line (`n0`).
    pub tag: String,
    /// Writes each email's text too. It may hold a link that lets whoever reads it into an
    /// account, so this is for development.
    pub text: bool,
}

impl Journal {
    /// What is written of `mail`.
    fn entry(&self, mail: &Outgoing) -> String {
        let what = format!("{}: mail {} to {}: {}", self.tag, mail.message_id, mail.to, mail.subject);
        if self.text { format!("{what}\n{}", mail.text) } else { format!("{what} (no mail server is configured, so it went no further; mail.print_text would show its text here)") }
    }
}

impl Transport for Journal {
    fn send(&self, mail: &Outgoing) -> Result<Option<String>, SendError> {
        eprintln!("{}", self.entry(mail));
        Ok(None)
    }
}

/// Keeps every email sent, for tests; and can fail the next few.
#[derive(Clone, Default)]
pub struct Memory {
    sent: Arc<Mutex<Vec<Outgoing>>>,
    failing: Arc<Mutex<Vec<SendError>>>,
}

impl Memory {
    pub fn sent(&self) -> Vec<Outgoing> {
        self.sent.lock().expect("memory transport lock").clone()
    }

    /// The next send fails with `error`.
    pub fn fail_next(&self, error: SendError) {
        self.failing.lock().expect("memory transport lock").push(error);
    }
}

impl Transport for Memory {
    fn send(&self, mail: &Outgoing) -> Result<Option<String>, SendError> {
        if let Some(e) = self.failing.lock().expect("memory transport lock").pop() {
            return Err(e);
        }
        let mut sent = self.sent.lock().expect("memory transport lock");
        sent.push(mail.clone());
        Ok(Some(format!("memory-{}", sent.len())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_journal_holds_a_mails_text_only_if_asked() {
        let mail = Outgoing {
            message_id: "<1@shop>".into(),
            from: "shop@example.com".into(),
            to: "ann@example.com".into(),
            subject: "Choose a new password".into(),
            text: "https://shop.example.com/reset?token=abc".into(),
            html: None,
        };
        let entry = |text| Journal { tag: "n0".into(), text }.entry(&mail);
        assert!(entry(false).starts_with("n0: mail <1@shop> to ann@example.com: Choose a new password (no mail server"));
        assert_eq!((entry(false).lines().count(), entry(false).contains("token")), (1, false));
        assert_eq!(entry(true), "n0: mail <1@shop> to ann@example.com: Choose a new password\nhttps://shop.example.com/reset?token=abc");
        assert!(!MailConfig::default().print_text);
    }
}
