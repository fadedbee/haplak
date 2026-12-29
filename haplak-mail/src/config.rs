//! The `"mail"` config object, shared with the command line (`--mail-*`, with the `cli`
//! feature).
//!
//! ```json
//! "mail": {"from": "Shop <shop@example.com>", "smtp_host": "smtp.example.com",
//!          "smtp_username": "shop", "smtp_password_file": "/etc/shop/smtp-password"}
//! ```
//!
//! Without `smtp_host`, emails go to the node's journal: a line for each, and its text too if
//! `print_text` is on.

use crate::transport::{Journal, Smtp, Transport};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Arc;

/// How the connection to the mail server is secured.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "cli", derive(clap::ValueEnum))]
#[serde(rename_all = "lowercase")]
pub enum Security {
    /// Plain, upgraded with STARTTLS (port 587).
    #[default]
    Starttls,
    /// TLS from the start (port 465).
    Tls,
    /// Neither (port 25): only for a server on this host, or in tests.
    None,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "cli", derive(clap::Args))]
#[serde(default, deny_unknown_fields)]
pub struct MailConfig {
    /// Who emails are from, such as "Shop <shop@example.com>" [default: the app's name at localhost].
    #[cfg_attr(feature = "cli", arg(long = "mail-from", value_name = "ADDRESS"))]
    pub from: Option<String>,
    /// The mail server; without it, each email is a line in the node's journal.
    #[cfg_attr(feature = "cli", arg(long = "mail-smtp-host", value_name = "HOST"))]
    pub smtp_host: Option<String>,
    /// The mail server's port [default: 587 with STARTTLS, 465 with TLS, 25 with neither].
    #[cfg_attr(feature = "cli", arg(long = "mail-smtp-port", value_name = "PORT"))]
    pub smtp_port: Option<u16>,
    #[cfg_attr(feature = "cli", arg(long = "mail-smtp-security", value_enum, default_value_t = Security::Starttls))]
    pub smtp_security: Security,
    /// The name to log in to the mail server with, if it wants one.
    #[cfg_attr(feature = "cli", arg(long = "mail-smtp-username", value_name = "NAME"))]
    pub smtp_username: Option<String>,
    /// A file holding the mail server's password (as `secret_file` holds the cluster's).
    #[cfg_attr(feature = "cli", arg(long = "mail-smtp-password-file", value_name = "FILE"))]
    pub smtp_password_file: Option<PathBuf>,
    /// Without a mail server, write each email's whole text to the node's journal, the links it
    /// holds included: for development.
    #[cfg_attr(feature = "cli", arg(long = "mail-print-text"))]
    pub print_text: bool,
}

impl MailConfig {
    pub fn port(&self) -> u16 {
        self.smtp_port.unwrap_or(match self.smtp_security {
            Security::Starttls => 587,
            Security::Tls => 465,
            Security::None => 25,
        })
    }

    /// Who emails are from: `from`, else `app <app@localhost>`.
    pub fn from_address(&self, app: &str) -> String {
        self.from.clone().unwrap_or_else(|| format!("{app} <{}@localhost>", app.to_lowercase().replace(char::is_whitespace, "-")))
    }

    /// Where emails go: the mail server, else the journal (each line starting `tag`).
    pub fn transport(&self, tag: &str) -> Result<Arc<dyn Transport>, String> {
        self.check()?;
        match &self.smtp_host {
            Some(_) => Ok(Arc::new(Smtp::new(self)?)),
            None => Ok(Arc::new(Journal { tag: tag.to_string(), text: self.print_text })),
        }
    }

    /// Checks what can be checked without the server.
    pub fn check(&self) -> Result<(), String> {
        if self.smtp_username.is_some() != self.smtp_password_file.is_some() {
            return Err("mail: smtp_username and smtp_password_file go together".into());
        }
        if self.smtp_host.is_none() && (self.smtp_username.is_some() || self.smtp_port.is_some()) {
            return Err("mail: the smtp_* settings need smtp_host".into());
        }
        Ok(())
    }
}
