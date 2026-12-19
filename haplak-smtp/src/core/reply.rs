//! Replies: a code (RFC 5321), an enhanced status code (RFC 3463) and text.

use std::fmt;

/// `550 5.1.1 No such mailbox`: what a server says, or said.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reply {
    pub code: u16,
    /// Its enhanced code, if it has one: `(5, 1, 1)`.
    pub status: Option<(u8, u16, u16)>,
    /// One or more lines.
    pub text: String,
}

impl Reply {
    pub fn new(code: u16, status: (u8, u16, u16), text: impl Into<String>) -> Reply {
        Reply { code, status: Some(status), text: text.into() }
    }

    /// Without an enhanced code (greetings and `354` have none).
    pub fn plain(code: u16, text: impl Into<String>) -> Reply {
        Reply { code, status: None, text: text.into() }
    }

    /// `250 2.0.0`.
    pub fn ok(text: impl Into<String>) -> Reply {
        Reply::new(250, (2, 0, 0), text)
    }

    /// `451 4.3.0`: nothing is wrong with the message, so the sender should try again.
    pub fn try_later(text: impl Into<String>) -> Reply {
        Reply::new(451, (4, 3, 0), text)
    }

    pub fn is_ok(&self) -> bool {
        (200..300).contains(&self.code)
    }

    /// A refusal that trying again won't change.
    pub fn is_permanent(&self) -> bool {
        self.code >= 500
    }

    /// Its enhanced code, or the general one for its class (`5.0.0`).
    pub fn status_text(&self) -> String {
        let (a, b, c) = self.status.unwrap_or(((self.code / 100).min(9) as u8, 0, 0));
        format!("{a}.{b}.{c}")
    }

    /// On the wire: each line with the code, all but the last with `-`. Line breaks within
    /// the text (from another server's reply, say) only ever start another such line.
    pub fn encode(&self) -> Vec<u8> {
        let status = self.status.map(|(a, b, c)| format!("{a}.{b}.{c} ")).unwrap_or_default();
        let lines: Vec<&str> = self.text.split(['\r', '\n']).filter(|l| !l.is_empty()).collect();
        let lines = if lines.is_empty() { vec![""] } else { lines };
        let mut out = String::new();
        for (i, line) in lines.iter().enumerate() {
            let sep = if i + 1 < lines.len() { '-' } else { ' ' };
            out.push_str(&format!("{}{sep}{status}{}\r\n", self.code, line.chars().filter(|c| !c.is_control()).collect::<String>()));
        }
        out.into_bytes()
    }
}

impl fmt::Display for Reply {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.code)?;
        if let Some((a, b, c)) = self.status {
            write!(f, " {a}.{b}.{c}")?;
        }
        write!(f, " {}", self.text.replace(['\r', '\n'], " "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replies_on_the_wire() {
        assert_eq!(Reply::ok("Queued").encode(), b"250 2.0.0 Queued\r\n");
        assert_eq!(Reply::plain(354, "Go on").encode(), b"354 Go on\r\n");
        assert_eq!(Reply::new(550, (5, 7, 1), "one\r\n250 two\n").encode(), b"550-5.7.1 one\r\n550 5.7.1 250 two\r\n");
        assert_eq!(Reply::plain(421, "").encode(), b"421 \r\n");
        assert_eq!(Reply::plain(550, "no").status_text(), "5.0.0");
        assert!(Reply::plain(550, "no").is_permanent() && !Reply::try_later("x").is_permanent());
    }
}
