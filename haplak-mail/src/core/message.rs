//! What a transport sends: an email's content, opened, with its sender and `Message-ID`.

/// One email, ready to send.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outgoing {
    /// `<id@domain>`, from the email's id and the sender's domain, so a mail system can drop
    /// a copy sent twice (delivery is at least once).
    pub message_id: String,
    /// `App <app@example.com>`.
    pub from: String,
    pub to: String,
    pub subject: String,
    pub text: String,
    pub html: Option<String>,
}

/// `<id@example.com>` for email `id` from `from` (`App <app@example.com>` or
/// `app@example.com`); `localhost` when it names no domain.
pub fn message_id(id: &str, from: &str) -> String {
    let address = from.rsplit_once('<').map_or(from, |(_, a)| a.trim_end_matches('>'));
    let domain = address.rsplit_once('@').map(|(_, d)| d.trim()).filter(|d| !d.is_empty()).unwrap_or("localhost");
    format!("<{id}@{domain}>")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn message_ids_come_from_the_email_and_the_senders_domain() {
        assert_eq!(message_id("abc", "App <app@example.com>"), "<abc@example.com>");
        assert_eq!(message_id("abc", "shop@mail.example.org"), "<abc@mail.example.org>");
        assert_eq!(message_id("abc", "nobody"), "<abc@localhost>");
    }
}
