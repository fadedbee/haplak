//! A client's side of one connection, sending one message, as a state machine: the driver
//! sends, reads and starts TLS as [`Session::next`] says, until it's [`Action::Done`].

use crate::pure::address::Address;
use crate::pure::reply::Reply;
use crate::pure::server::{Credentials, Notify, Return};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;

/// The longest reply read.
const MAX_REPLY: usize = 64 * 1024;

/// What to send, but for the message itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Envelope {
    /// `None` for a bounce (`<>`).
    pub from: Option<Address>,
    pub to: Vec<To>,
    /// The message's size in bytes.
    pub size: usize,
    /// It has bytes beyond ASCII.
    pub eight_bit: bool,
    /// Its headers have UTF-8 (RFC 6532), so it needs SMTPUTF8.
    pub utf8: bool,
    pub ret: Option<Return>,
    pub envelope_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct To {
    pub address: Address,
    pub notify: Notify,
    pub original: Option<String>,
}

impl To {
    pub fn new(address: Address) -> To {
        To { address, notify: Notify::default(), original: None }
    }
}

impl Envelope {
    /// An envelope for `message`, with nothing special asked for.
    pub fn new(from: Option<Address>, to: Vec<Address>, message: &[u8]) -> Envelope {
        let headers = message.windows(4).position(|w| w == b"\r\n\r\n").unwrap_or(message.len());
        Envelope {
            from,
            to: to.into_iter().map(To::new).collect(),
            size: message.len(),
            eight_bit: !message.is_ascii(),
            utf8: !message[..headers].is_ascii(),
            ret: None,
            envelope_id: None,
        }
    }
}

/// Whether the connection must be encrypted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tls {
    /// It already is (port 465).
    Already,
    /// With STARTTLS, or the message isn't sent.
    Required,
    /// With STARTTLS if the server has it.
    IfOffered,
    /// No.
    Never,
}

#[derive(Clone, Debug)]
pub struct Config {
    /// This host's name, for EHLO.
    pub hostname: String,
    pub tls: Tls,
    pub login: Option<Credentials>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Action {
    Read,
    Send(Vec<u8>),
    /// Do the client's side of a TLS handshake, then call [`Session::tls_started`].
    StartTls,
    /// Send the message (through a [`DataEncoder`](crate::pure::data::DataEncoder)), then call
    /// [`Session::message_sent`].
    SendMessage,
    /// Close the connection: this is how it went.
    Done(Outcome),
}

/// How it went.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// What became of the message for each recipient, in the envelope's order.
    Recipients(Vec<Reply>),
    /// It got no further than this, for any of them.
    Refused(Reply),
    /// The server has no STARTTLS, and it's required.
    NoTls,
}

impl Outcome {
    /// The reply for each of `n` recipients.
    pub fn replies(&self, n: usize) -> Vec<Reply> {
        match self {
            Outcome::Recipients(r) => r.clone(),
            Outcome::Refused(r) => vec![r.clone(); n],
            Outcome::NoTls => vec![Reply::new(454, (4, 7, 0), "The server doesn't offer TLS, which its policy or ours requires"); n],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Wait {
    Greeting,
    Ehlo,
    Helo,
    StartTls,
    Login,
    Mail,
    /// The reply for this recipient.
    Rcpt(usize),
    Data,
    Sent,
    Nothing,
}

#[derive(Debug, Default)]
struct Offers {
    starttls: bool,
    pipelining: bool,
    size: Option<usize>,
    eight_bit: bool,
    utf8: bool,
    dsn: bool,
    plain: bool,
    login: bool,
}

#[derive(Debug)]
pub struct Session {
    config: Config,
    envelope: Envelope,
    input: Vec<u8>,
    /// Lines of a reply still coming.
    partial: Vec<(u16, String)>,
    wait: Wait,
    act: Vec<Action>,
    tls: bool,
    offers: Offers,
    replies: Vec<Reply>,
    /// `AUTH LOGIN`'s second line, sent once the server asks for it.
    login_password: Option<String>,
}

impl Session {
    pub fn new(config: Config, envelope: Envelope) -> Session {
        let tls = config.tls == Tls::Already;
        Session { config, envelope, input: Vec::new(), partial: Vec::new(), wait: Wait::Greeting, act: Vec::new(), tls, offers: Offers::default(), replies: Vec::new(), login_password: None }
    }

    pub fn receive(&mut self, bytes: &[u8]) {
        self.input.extend_from_slice(bytes);
    }

    pub fn tls_started(&mut self) {
        // What came before the handshake may not be the server's.
        self.input.clear();
        self.partial.clear();
        self.tls = true;
        self.send(format!("EHLO {}\r\n", self.config.hostname), Wait::Ehlo);
    }

    pub fn message_sent(&mut self) {
        self.wait = Wait::Sent;
    }

    /// Whether the message has begun to be sent, so a connection lost now may or may not
    /// have delivered it.
    pub fn in_doubt(&self) -> bool {
        self.wait == Wait::Sent
    }

    /// The recipients refused so far, for a connection lost before the end: their replies
    /// stand. `None` for those still undecided.
    pub fn decided(&self) -> Vec<Option<Reply>> {
        (0..self.envelope.to.len()).map(|i| self.replies.get(i).filter(|r| !r.is_ok()).cloned()).collect()
    }

    #[allow(clippy::should_implement_trait)] // the machine's next step, not an iterator's next item
    pub fn next(&mut self) -> Action {
        loop {
            if !self.act.is_empty() {
                return self.act.remove(0);
            }
            if self.wait == Wait::Nothing {
                return Action::Read;
            }
            match self.reply() {
                Some(Ok(r)) => self.on_reply(r),
                Some(Err(e)) => self.done(Outcome::Refused(Reply::new(451, (4, 5, 0), e))),
                None => return Action::Read,
            }
        }
    }

    fn send(&mut self, text: String, wait: Wait) {
        self.act.push(Action::Send(text.into_bytes()));
        self.wait = wait;
    }

    fn done(&mut self, outcome: Outcome) {
        self.act.push(Action::Send(b"QUIT\r\n".to_vec()));
        self.act.push(Action::Done(outcome));
        self.wait = Wait::Nothing;
    }

    /// The next whole reply.
    fn reply(&mut self) -> Option<Result<Reply, String>> {
        loop {
            let Some(end) = self.input.iter().position(|&b| b == b'\n') else {
                return (self.input.len() > MAX_REPLY).then(|| Err("The server's reply never ended".into()));
            };
            let line: Vec<u8> = self.input.drain(..=end).collect();
            let line = String::from_utf8_lossy(&line).trim_end().to_string();
            let code = line.get(..3).and_then(|c| c.parse::<u16>().ok()).filter(|c| (200..600).contains(c));
            let (Some(code), sep) = (code, line.as_bytes().get(3).copied().unwrap_or(b' ')) else {
                return Some(Err(format!("The server's reply isn't SMTP: {}", line.chars().take(80).collect::<String>())));
            };
            if self.partial.len() > 200 {
                return Some(Err("The server's reply never ended".into()));
            }
            self.partial.push((code, line.get(4..).unwrap_or("").to_string()));
            if sep != b'-' {
                return Some(Ok(whole(std::mem::take(&mut self.partial))));
            }
        }
    }

    fn on_reply(&mut self, r: Reply) {
        // A server may hang up at any time, saying so.
        if r.code == 421 {
            return self.done(Outcome::Refused(r));
        }
        match self.wait {
            Wait::Greeting if r.is_ok() => self.send(format!("EHLO {}\r\n", self.config.hostname), Wait::Ehlo),
            Wait::Greeting => self.done(Outcome::Refused(r)),
            Wait::Ehlo if r.is_ok() => {
                self.offers = offers(&r);
                self.after_ehlo();
            }
            // Too old a server for EHLO.
            Wait::Ehlo if r.is_permanent() => self.send(format!("HELO {}\r\n", self.config.hostname), Wait::Helo),
            Wait::Helo if r.is_ok() => {
                self.offers = Offers::default();
                self.after_ehlo();
            }
            Wait::Ehlo | Wait::Helo => self.done(Outcome::Refused(r)),
            Wait::StartTls if r.code == 220 => {
                self.act.push(Action::StartTls);
                self.wait = Wait::Nothing;
            }
            // It offered TLS, and can't: no certificate, say.
            Wait::StartTls if self.config.tls == Tls::Required => self.done(Outcome::Refused(Reply { code: 454, status: Some((4, 7, 0)), text: r.text })),
            Wait::StartTls => self.envelope(),
            Wait::Login if r.code == 235 => self.envelope(),
            Wait::Login if r.code == 334 && self.login_password.is_some() => {
                let password = self.login_password.take().expect("checked");
                self.send(password, Wait::Login);
            }
            Wait::Login => self.done(Outcome::Refused(r)),
            Wait::Mail if r.is_ok() => {
                if self.offers.pipelining {
                    self.wait = Wait::Rcpt(0); // sent already
                } else {
                    self.send(self.rcpt(0), Wait::Rcpt(0));
                }
            }
            Wait::Mail => self.done(Outcome::Refused(r)),
            Wait::Rcpt(i) => {
                self.replies.push(r);
                let next = i + 1;
                if next < self.envelope.to.len() {
                    if self.offers.pipelining {
                        self.wait = Wait::Rcpt(next);
                    } else {
                        self.send(self.rcpt(next), Wait::Rcpt(next));
                    }
                } else if self.replies.iter().any(Reply::is_ok) {
                    self.send("DATA\r\n".into(), Wait::Data);
                } else {
                    self.done(Outcome::Recipients(self.replies.clone()));
                }
            }
            Wait::Data if r.code == 354 => {
                self.act.push(Action::SendMessage);
                self.wait = Wait::Nothing;
            }
            Wait::Data | Wait::Sent => {
                // One reply for every recipient accepted.
                let r = if r.code == 354 { Reply::new(451, (4, 5, 0), "An odd reply from the server") } else { r };
                let all = self.replies.iter().map(|had| if had.is_ok() { r.clone() } else { had.clone() }).collect();
                self.done(Outcome::Recipients(all));
            }
            Wait::Nothing => {}
        }
    }

    fn after_ehlo(&mut self) {
        match self.config.tls {
            Tls::Required | Tls::IfOffered if !self.tls && self.offers.starttls => self.send("STARTTLS\r\n".into(), Wait::StartTls),
            Tls::Required if !self.tls => self.done(Outcome::NoTls),
            _ => self.login(),
        }
    }

    fn login(&mut self) {
        let Some(c) = self.config.login.clone() else { return self.envelope() };
        // LOGIN only for a server without PLAIN: both send the password.
        if !self.offers.plain && self.offers.login {
            self.login_password = Some(format!("{}\r\n", STANDARD.encode(&c.password)));
            self.send(format!("AUTH LOGIN {}\r\n", STANDARD.encode(&c.username)), Wait::Login);
            return;
        }
        self.send(format!("AUTH PLAIN {}\r\n", STANDARD.encode(format!("\0{}\0{}", c.username, c.password))), Wait::Login);
    }

    fn envelope(&mut self) {
        let e = &self.envelope;
        if let Some(max) = self.offers.size
            && max > 0
            && e.size > max
        {
            return self.done(Outcome::Refused(Reply::new(552, (5, 3, 4), format!("The server takes messages of at most {max} bytes"))));
        }
        let utf8 = e.utf8 || e.from.iter().chain(e.to.iter().map(|t| &t.address)).any(Address::needs_utf8);
        if utf8 && !self.offers.utf8 {
            return self.done(Outcome::Refused(Reply::new(553, (5, 6, 7), "The server can't take internationalised addresses (SMTPUTF8)")));
        }
        let mut mail = format!("MAIL FROM:<{}>", e.from.as_ref().map(Address::to_string).unwrap_or_default());
        if self.offers.size.is_some() {
            mail.push_str(&format!(" SIZE={}", e.size));
        }
        if e.eight_bit && self.offers.eight_bit {
            mail.push_str(" BODY=8BITMIME");
        }
        if utf8 {
            mail.push_str(" SMTPUTF8");
        }
        if self.offers.dsn {
            if let Some(ret) = e.ret {
                mail.push_str(if ret == Return::Full { " RET=FULL" } else { " RET=HDRS" });
            }
            if let Some(id) = &e.envelope_id {
                mail.push_str(&format!(" ENVID={}", xtext(id)));
            }
        }
        mail.push_str("\r\n");
        if self.offers.pipelining {
            (0..self.envelope.to.len()).for_each(|i| mail.push_str(&self.rcpt(i)));
        }
        self.send(mail, Wait::Mail);
    }

    fn rcpt(&self, i: usize) -> String {
        let to = &self.envelope.to[i];
        let mut out = format!("RCPT TO:<{}>", to.address);
        if self.offers.dsn {
            if to.notify != Notify::default() {
                let wants: Vec<&str> = [(to.notify.success, "SUCCESS"), (to.notify.failure, "FAILURE"), (to.notify.delay, "DELAY")].into_iter().filter(|(w, _)| *w).map(|(_, n)| n).collect();
                out.push_str(&format!(" NOTIFY={}", if wants.is_empty() { "NEVER".into() } else { wants.join(",") }));
            }
            if let Some(original) = &to.original {
                out.push_str(&format!(" ORCPT=rfc822;{}", xtext(original)));
            }
        }
        out.push_str("\r\n");
        out
    }
}

/// A reply from its lines, its enhanced code (if each line has one) taken off.
fn whole(lines: Vec<(u16, String)>) -> Reply {
    let code = lines.last().expect("at least one line").0;
    let status = lines.last().and_then(|(_, l)| enhanced(l)).filter(|(s, _)| s.0 as u16 == code / 100).map(|(s, _)| s);
    let text: Vec<String> = lines
        .into_iter()
        .map(|(_, l)| match enhanced(&l) {
            Some((_, rest)) if status.is_some() => rest.to_string(),
            _ => l,
        })
        .collect();
    Reply { code, status, text: text.join("\n") }
}

/// `5.1.1 No such user`: its code, and the rest.
fn enhanced(line: &str) -> Option<((u8, u16, u16), &str)> {
    let (first, rest) = line.split_once(' ').unwrap_or((line, ""));
    let mut parts = first.split('.');
    let class = parts.next()?.parse().ok().filter(|c| matches!(c, 2 | 4 | 5))?;
    let (subject, detail) = (parts.next()?.parse().ok()?, parts.next()?.parse().ok()?);
    parts.next().is_none().then_some(((class, subject, detail), rest))
}

fn offers(r: &Reply) -> Offers {
    let mut o = Offers::default();
    for line in r.text.lines().skip(1) {
        let mut words = line.split_ascii_whitespace().map(str::to_ascii_uppercase);
        match words.next().as_deref() {
            Some("STARTTLS") => o.starttls = true,
            Some("PIPELINING") => o.pipelining = true,
            Some("SIZE") => o.size = Some(words.next().and_then(|n| n.parse().ok()).unwrap_or(0)),
            Some("8BITMIME") => o.eight_bit = true,
            Some("SMTPUTF8") => o.utf8 = true,
            Some("DSN") => o.dsn = true,
            Some("AUTH") => {
                let kinds: Vec<String> = words.collect();
                o.plain = kinds.iter().any(|k| k == "PLAIN");
                o.login = kinds.iter().any(|k| k == "LOGIN");
            }
            _ => {}
        }
    }
    o
}

/// RFC 3461's encoding: anything but printable ASCII (and `+`, `=`) as `+XX`.
fn xtext(s: &str) -> String {
    s.bytes().map(|b| if matches!(b, b'!'..=b'~') && b != b'+' && b != b'=' { (b as char).to_string() } else { format!("+{b:02X}") }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn addr(s: &str) -> Address {
        Address::parse(s).unwrap()
    }

    fn config(tls: Tls, login: bool) -> Config {
        Config { hostname: "node0.mail.test".into(), tls, login: login.then(|| Credentials { username: "ann".into(), password: "pw".into() }) }
    }

    /// Runs a session against a script: each thing the client does, and the server's reply.
    fn script(config: Config, envelope: Envelope, steps: &[(&str, &str)]) -> Outcome {
        let mut s = Session::new(config, envelope);
        let mut steps = steps.iter();
        let mut sent = String::new();
        loop {
            match s.next() {
                Action::Send(b) => sent.push_str(&String::from_utf8(b).unwrap()),
                Action::StartTls => {
                    sent.push_str("[tls]");
                    s.receive(b"250 planted\r\n");
                    s.tls_started();
                }
                Action::SendMessage => {
                    sent.push_str("[message]");
                    s.message_sent();
                }
                Action::Read => {
                    let (want, reply) = steps.next().expect("the script goes on");
                    assert_eq!(sent, want.replace('\n', "\r\n"));
                    sent.clear();
                    s.receive(reply.replace('\n', "\r\n").as_bytes());
                }
                Action::Done(o) => {
                    assert!(steps.next().is_none(), "more was expected");
                    assert!(sent.ends_with("QUIT\r\n"));
                    return o;
                }
            }
        }
    }

    const EHLO: &str = "EHLO node0.mail.test\n";

    #[test]
    fn sends_over_starttls_with_pipelining_and_a_result_for_each() {
        let e = Envelope::new(Some(addr("ann@a.test")), vec![addr("bob@b.test"), addr("no@b.test")], "Subject: é\r\n\r\nx".as_bytes());
        let o = script(
            config(Tls::IfOffered, false),
            e,
            &[
                ("", "220 b.test ESMTP\n"),
                (EHLO, "250-b.test\n250 STARTTLS\n"),
                ("STARTTLS\n", "220 go\n"),
                ("[tls]EHLO node0.mail.test\n", "250-b.test\n250-PIPELINING\n250-SIZE 1000\n250-8BITMIME\n250 SMTPUTF8\n"),
                ("MAIL FROM:<ann@a.test> SIZE=16 BODY=8BITMIME SMTPUTF8\nRCPT TO:<bob@b.test>\nRCPT TO:<no@b.test>\n", "250 ok\n250 ok\n550-5.1.1 No such\n550 5.1.1 user\n"),
                ("DATA\n", "354 go\n"),
                ("[message]", "250 2.0.0 queued as 7\n"),
            ],
        );
        assert_eq!(o, Outcome::Recipients(vec![Reply::ok("queued as 7"), Reply::new(550, (5, 1, 1), "No such\nuser")]));
    }

    #[test]
    fn logs_in_to_a_relay_by_either_means() {
        let e = || Envelope::new(None, vec![addr("bob@b.test")], b"x");
        let rest = [("MAIL FROM:<>\n", "250 ok\n"), ("RCPT TO:<bob@b.test>\n", "250 ok\n"), ("DATA\n", "354 go\n"), ("[message]", "250 ok\n")];
        let mut plain = vec![("", "220 x\n"), (EHLO, "250-x\n250 AUTH LOGIN PLAIN\n"), ("AUTH PLAIN AGFubgBwdw==\n", "235 ok\n")];
        plain.extend(rest);
        assert!(matches!(script(config(Tls::Already, true), e(), &plain), Outcome::Recipients(r) if r[0].is_ok()));
        let mut login = vec![("", "220 x\n"), (EHLO, "250-x\n250 AUTH LOGIN\n"), ("AUTH LOGIN YW5u\n", "334 UGFzc3dvcmQ6\n"), ("cHc=\n", "235 ok\n")];
        login.extend(rest);
        assert!(matches!(script(config(Tls::Already, true), e(), &login), Outcome::Recipients(r) if r[0].is_ok()));
        let bad = [("", "220 x\n"), (EHLO, "250-x\n250 AUTH PLAIN\n"), ("AUTH PLAIN AGFubgBwdw==\n", "535 5.7.8 no\n")];
        assert_eq!(script(config(Tls::Already, true), e(), &bad), Outcome::Refused(Reply::new(535, (5, 7, 8), "no")));
    }

    #[test]
    fn never_without_tls_when_it_is_required_and_the_password_never_before_it() {
        let e = || Envelope::new(None, vec![addr("bob@b.test")], b"x");
        assert_eq!(script(config(Tls::Required, true), e(), &[("", "220 x\n"), (EHLO, "250-x\n250 AUTH PLAIN\n")]), Outcome::NoTls);
        let refused = script(config(Tls::Required, true), e(), &[("", "220 x\n"), (EHLO, "250-x\n250 STARTTLS\n"), ("STARTTLS\n", "554 no\n")]);
        assert!(!refused.replies(1)[0].is_permanent(), "tried again later");
    }

    #[test]
    fn says_no_itself_when_the_server_could_not() {
        let big = Envelope::new(None, vec![addr("b@b.test")], &[b'x'; 50]);
        let o = script(config(Tls::Never, false), big, &[("", "220 x\n"), (EHLO, "250-x\n250 SIZE 49\n")]);
        assert!(matches!(o, Outcome::Refused(r) if r.code == 552));
        let utf8 = Envelope::new(None, vec![addr("jürgen@b.test")], b"x");
        let o = script(config(Tls::Never, false), utf8, &[("", "220 x\n"), (EHLO, "502 what\n"), ("HELO node0.mail.test\n", "250 x\n")]);
        assert!(matches!(o, Outcome::Refused(r) if r.status == Some((5, 6, 7))));
        for odd in ["HTTP/1.1 400\n", "99 x\n", "\n"] {
            assert!(matches!(script(config(Tls::Never, false), Envelope::new(None, vec![addr("b@b.test")], b"x"), &[("", odd)]), Outcome::Refused(r) if r.code == 451));
        }
    }

    #[test]
    fn asks_for_delivery_notices_where_they_are_understood() {
        let mut e = Envelope::new(Some(addr("a@a.test")), vec![addr("b@b.test")], b"x");
        e.ret = Some(Return::Headers);
        e.envelope_id = Some("id 1+".into());
        e.to[0].notify = Notify { success: true, failure: true, delay: false };
        e.to[0].original = Some("b@old.test".into());
        let o = script(
            config(Tls::Never, false),
            e,
            &[
                ("", "220 x\n"),
                (EHLO, "250-x\n250 DSN\n"),
                ("MAIL FROM:<a@a.test> RET=HDRS ENVID=id+201+2B\n", "250 ok\n"),
                ("RCPT TO:<b@b.test> NOTIFY=SUCCESS,FAILURE ORCPT=rfc822;b@old.test\n", "450 4.2.0 later\n"),
            ],
        );
        assert_eq!(o, Outcome::Recipients(vec![Reply::new(450, (4, 2, 0), "later")]));
    }
}
