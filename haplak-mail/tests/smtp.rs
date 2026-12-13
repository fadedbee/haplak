//! The SMTP transport, against a minimal mail server in the test: what it sends, and how a
//! refusal comes back.

use haplak_mail::{MailConfig, Outgoing, Security, Smtp, Transport};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::mpsc;

/// Accepts one connection, answers SMTP, and sends back what it was told; refuses every
/// recipient when `refuse` is set.
fn server(refuse: bool) -> (u16, mpsc::Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut out = stream.try_clone().unwrap();
        let mut lines = BufReader::new(stream);
        let mut said = String::new();
        out.write_all(b"220 test ESMTP\r\n").unwrap();
        let mut line = String::new();
        let mut data = false;
        while lines.read_line(&mut line).unwrap_or(0) > 0 {
            said.push_str(&line);
            let reply: &[u8] = if data {
                if line == ".\r\n" {
                    data = false;
                    b"250 2.0.0 Ok: queued as ABC123\r\n"
                } else {
                    b""
                }
            } else {
                match line.get(..4).unwrap_or("").to_ascii_uppercase().as_str() {
                    "EHLO" | "HELO" => b"250 test\r\n",
                    "MAIL" => b"250 2.1.0 Ok\r\n",
                    "RCPT" if refuse => b"550 5.1.1 No such user\r\n",
                    "RCPT" => b"250 2.1.5 Ok\r\n",
                    "DATA" => {
                        data = true;
                        b"354 End data with <CR><LF>.<CR><LF>\r\n"
                    }
                    "QUIT" => {
                        out.write_all(b"221 Bye\r\n").unwrap();
                        break;
                    }
                    _ => b"250 Ok\r\n",
                }
            };
            out.write_all(reply).unwrap();
            line.clear();
        }
        let _ = tx.send(said);
    });
    (port, rx)
}

fn smtp(port: u16) -> Smtp {
    let cfg = MailConfig { smtp_host: Some("127.0.0.1".into()), smtp_port: Some(port), smtp_security: Security::None, ..MailConfig::default() };
    Smtp::new(&cfg).unwrap()
}

fn mail() -> Outgoing {
    Outgoing {
        message_id: "<abc@example.com>".into(),
        from: "App <app@example.com>".into(),
        to: "ann@example.com".into(),
        subject: "Reset your password".into(),
        text: "Follow this link: https://app.example.com/reset?token=t".into(),
        html: Some("<p>Follow <a href=\"https://app.example.com/reset?token=t\">this link</a>.</p>".into()),
    }
}

#[test]
fn an_email_goes_as_text_and_html_with_its_message_id() {
    let (port, said) = server(false);
    let id = smtp(port).send(&mail()).unwrap();
    assert_eq!(id.as_deref(), Some("2.0.0 Ok: queued as ABC123"));
    let said = said.recv().unwrap();
    for part in ["MAIL FROM:<app@example.com>", "RCPT TO:<ann@example.com>", "Message-ID: <abc@example.com>", "Subject: Reset your password", "multipart/alternative", "text/plain", "text/html", "Follow this link"] {
        assert!(said.contains(part), "{part:?} missing from:\n{said}");
    }
}

#[test]
fn a_refused_recipient_is_a_permanent_failure() {
    let (port, _said) = server(true);
    let e = smtp(port).send(&mail()).unwrap_err();
    assert!(e.permanent && e.error.contains("No such user"), "{e:?}");
}

#[test]
fn a_bad_address_fails_for_good_without_a_server() {
    let e = smtp(1).send(&Outgoing { to: "not an address".into(), ..mail() }).unwrap_err();
    assert!(e.permanent, "{e:?}");
}

#[test]
fn the_config_checks_what_it_can() {
    assert!(MailConfig { smtp_username: Some("u".into()), ..MailConfig::default() }.check().is_err());
    assert!(MailConfig { smtp_port: Some(25), ..MailConfig::default() }.check().is_err(), "a port needs a host");
    assert_eq!(MailConfig::default().from_address("Demo App"), "Demo App <demo-app@localhost>");
    assert_eq!(MailConfig { smtp_security: Security::Tls, ..MailConfig::default() }.port(), 465);
}
