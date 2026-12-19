//! Delivery status notifications (RFC 3464): bounces, and notices of delay.

use crate::core::address::Address;
use crate::core::reply::Reply;

/// What has happened to a recipient's copy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// It won't be delivered.
    Failed,
    /// It hasn't been yet, and is still being tried.
    Delayed,
    /// It has been (told only to a sender who asked).
    Delivered,
}

/// A recipient to tell the sender about.
#[derive(Clone, Debug)]
pub struct About {
    pub recipient: Address,
    /// As the sender first wrote it (`ORCPT`).
    pub original: Option<String>,
    pub event: Event,
    /// The last thing its server said, and the server's name, if it got that far.
    pub reply: Reply,
    pub server: Option<String>,
}

pub struct Notice<'a> {
    /// The host writing this.
    pub host: &'a str,
    /// `postmaster@example.com`.
    pub from: &'a Address,
    pub to: &'a Address,
    /// `<...>`.
    pub message_id: &'a str,
    /// RFC 5322 dates, of this notice and of the message's arrival.
    pub date: &'a str,
    pub arrived: &'a str,
    pub envelope_id: Option<&'a str>,
    pub about: &'a [About],
    /// The message's headers, returned so the sender knows which it was.
    pub headers: &'a [u8],
}

impl Notice<'_> {
    /// The message, to be sent from `<>`.
    pub fn message(&self) -> Vec<u8> {
        let failed = self.about.iter().any(|a| a.event == Event::Failed);
        let delayed = self.about.iter().any(|a| a.event == Event::Delayed);
        let (subject, opening) = match (failed, delayed) {
            (true, _) => ("Your message wasn't delivered", "Your message couldn't be delivered to everyone it was for."),
            (false, true) => ("Your message is delayed", "Your message hasn't been delivered yet. It's still being tried, and you needn't send it again."),
            (false, false) => ("Your message was delivered", "Your message was delivered."),
        };
        let boundary = format!("dsn-{}", self.message_id.chars().filter(char::is_ascii_alphanumeric).take(40).collect::<String>());
        let mut out = format!(
            "From: Mail Delivery System <{}>\r\nTo: <{}>\r\nSubject: {subject}\r\nDate: {}\r\nMessage-ID: {}\r\nAuto-Submitted: auto-replied\r\n\
             MIME-Version: 1.0\r\nContent-Type: multipart/report; report-type=delivery-status;\r\n\tboundary=\"{boundary}\"\r\n\r\n\
             --{boundary}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: 8bit\r\n\r\n{opening}\r\n\r\n",
            self.from, self.to, self.date, self.message_id
        );
        for a in self.about {
            let what = match a.event {
                Event::Failed => "not delivered",
                Event::Delayed => "delayed",
                Event::Delivered => "delivered",
            };
            let who = a.server.as_deref().map(|s| format!(" ({s})")).unwrap_or_default();
            out.push_str(&format!("{}: {what}\r\n    {}{who}\r\n", a.recipient, line(&a.reply.to_string())));
        }
        out.push_str(&format!("\r\n--{boundary}\r\nContent-Type: message/delivery-status\r\n\r\nReporting-MTA: dns; {}\r\n", self.host));
        if let Some(id) = self.envelope_id {
            out.push_str(&format!("Original-Envelope-Id: {}\r\n", line(id)));
        }
        out.push_str(&format!("Arrival-Date: {}\r\n", self.arrived));
        for a in self.about {
            let action = match a.event {
                Event::Failed => "failed",
                Event::Delayed => "delayed",
                Event::Delivered => "delivered",
            };
            out.push_str("\r\n");
            if let Some(o) = &a.original {
                out.push_str(&format!("Original-Recipient: rfc822; {}\r\n", line(o)));
            }
            // A connection that failed is ours to describe; a reply's code is the server's.
            out.push_str(&format!("Final-Recipient: rfc822; {}\r\nAction: {action}\r\nStatus: {}\r\n", a.recipient, a.reply.status_text()));
            if let Some(server) = &a.server {
                out.push_str(&format!("Remote-MTA: dns; {}\r\nDiagnostic-Code: smtp; {}\r\n", line(server), line(&a.reply.to_string())));
            }
        }
        out.push_str(&format!("\r\n--{boundary}\r\nContent-Type: text/rfc822-headers\r\n\r\n"));
        let mut out = out.into_bytes();
        out.extend_from_slice(self.headers);
        if !self.headers.ends_with(b"\r\n") {
            out.extend_from_slice(b"\r\n");
        }
        out.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
        out
    }
}

/// On one line, whatever a server said.
fn line(text: &str) -> String {
    text.chars().map(|c| if c.is_control() { ' ' } else { c }).take(500).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bounce_says_who_and_why() {
        let a = |s: &str| Address::parse(s).unwrap();
        let about = [About { recipient: a("bob@b.test"), original: None, event: Event::Failed, reply: Reply::new(550, (5, 1, 1), "No such\r\nX-Evil: user"), server: Some("mx.b.test".into()) }];
        let notice = Notice {
            host: "node0.mail.test",
            from: &a("postmaster@mail.test"),
            to: &a("ann@a.test"),
            message_id: "<1.x@mail.test>",
            date: "Thu, 17 Dec 2026 12:00:00 +0000",
            arrived: "Thu, 17 Dec 2026 11:59:00 +0000",
            envelope_id: None,
            about: &about,
            headers: b"Subject: hello\r\n",
        };
        let text = String::from_utf8(notice.message()).unwrap();
        for want in [
            "Content-Type: multipart/report; report-type=delivery-status;",
            "Action: failed\r\nStatus: 5.1.1\r\nRemote-MTA: dns; mx.b.test\r\nDiagnostic-Code: smtp; 550 5.1.1 No such  X-Evil: user\r\n",
            "Final-Recipient: rfc822; bob@b.test\r\n",
            "\r\n\r\nSubject: hello\r\n\r\n--dsn-1xmailtest--\r\n",
            "Subject: Your message wasn't delivered\r\n",
        ] {
            assert!(text.contains(want), "{want}\n---\n{text}");
        }
        assert!(!text.contains("\r\nX-Evil") && !text.replace("\r\n", "").contains('\n'));
    }
}
