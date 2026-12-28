//! A server's side of one connection, as a state machine.
//!
//! The driver gives it bytes ([`Session::receive`]) and does what [`Session::next`] says:
//! send these, read more, start TLS, close, or [`Ask`] the mail server something and give
//! back its [`Answer`]. Rules of the protocol are kept here, so no handler can forget
//! them: no login before TLS, nothing kept of what came in plain text before it, no mail
//! from a submission client that hasn't logged in, and no message with bare CRs or LFs.

use crate::pure::address::Address;
use crate::pure::data::{DataDecoder, Newlines};
use crate::pure::lines::{Buffer, LineError};
use crate::pure::reply::Reply;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use smtp_proto::{
    AUTH_LOGIN, AUTH_PLAIN, Error, MAIL_BODY_8BITMIME, MAIL_RET_FULL, MAIL_RET_HDRS, MAIL_SMTPUTF8, RCPT_NOTIFY_DELAY, RCPT_NOTIFY_FAILURE,
    RCPT_NOTIFY_NEVER, RCPT_NOTIFY_SUCCESS, Request,
};

/// Commands not understood, or out of order, before the client is sent away.
pub const MAX_ERRORS: u32 = 10;
/// Recipients refused in one connection before the client is sent away (it's guessing).
pub const MAX_REFUSED: u32 = 20;

/// Who a port is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Other mail servers (port 25): nobody logs in.
    Relay,
    /// People's mail apps (465, 587): they must log in, over TLS.
    Submission,
}

#[derive(Clone, Debug)]
pub struct Config {
    /// This server's name, in its greeting.
    pub hostname: String,
    pub kind: Kind,
    /// The largest message taken, in bytes.
    pub max_size: usize,
    /// The most recipients of one message (RFC 5321 asks for at least 100).
    pub max_recipients: usize,
    /// Whether STARTTLS can be offered.
    pub starttls: bool,
}

/// `MAIL FROM`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sender {
    /// `None` for `<>`: a bounce, which must never itself bounce.
    pub address: Option<Address>,
    /// The size the client says the message is.
    pub size: Option<usize>,
    /// It may hold 8-bit text (`BODY=8BITMIME`).
    pub eight_bit: bool,
    /// Its addresses and headers may hold UTF-8 (`SMTPUTF8`).
    pub utf8: bool,
    /// What a bounce should return (`RET`).
    pub ret: Option<Return>,
    /// The sender's own id for it (`ENVID`), for a bounce to quote.
    pub envelope_id: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Return {
    Full,
    Headers,
}

/// `RCPT TO`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Recipient {
    pub mailbox: Mailbox,
    pub notify: Notify,
    /// The address the sender first wrote (`ORCPT`), for a bounce to quote.
    pub original: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mailbox {
    Address(Address),
    /// `<postmaster>`, with no domain, which every server must take (RFC 5321, 4.5.1).
    Postmaster,
}

/// When the sender wants to be told about a recipient (RFC 3461).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Notify {
    pub success: bool,
    pub failure: bool,
    pub delay: bool,
}

impl Default for Notify {
    /// What a client that says nothing gets.
    fn default() -> Notify {
        Notify { success: false, failure: true, delay: true }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct Credentials {
    pub username: String,
    pub password: String,
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Credentials({:?}, ..)", self.username)
    }
}

/// What to do next.
#[derive(Debug, PartialEq, Eq)]
pub enum Action {
    Read,
    Send(Vec<u8>),
    /// Do the server's side of a TLS handshake, then call [`Session::tls_started`].
    StartTls,
    /// Then call [`Session::answer`].
    Ask(Ask),
    Close,
}

/// A question for the mail server.
#[derive(Debug, PartialEq, Eq)]
pub enum Ask {
    /// A client has connected.
    Connect,
    /// It gave its name. This forgets any message begun, as [`Ask::Reset`] does.
    Helo(String),
    Login(Credentials),
    Mail(Sender),
    Rcpt(Recipient),
    /// It's about to send the message: any reason not to take it?
    Data,
    /// A piece of the message. Refusing one refuses the message.
    Chunk(Vec<u8>),
    /// The message has all come. Saying yes takes responsibility for it.
    End,
    /// Forget the message begun, if any. The answer makes no difference.
    Reset,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    /// Yes, with the usual reply.
    Yes,
    /// This reply, which says by its code whether it's a yes.
    Say(Reply),
}

#[derive(Debug)]
enum Mode {
    Commands,
    /// `AUTH`, waiting for the rest.
    Login(LoginStep),
    Data(DataDecoder),
    /// Bytes left of a chunk, and whether it's the last.
    Chunk { left: usize, last: bool },
    /// Say what's left to say, then close.
    Closing,
}

#[derive(Debug)]
enum LoginStep {
    Plain,
    LoginName,
    LoginPassword(String),
}

/// What was last asked.
#[derive(Debug, PartialEq, Eq)]
enum Asked {
    Connect,
    Helo { extended: bool },
    Login,
    Mail,
    Rcpt,
    Data,
    /// `BDAT`'s first chunk, of this size.
    FirstChunk { size: usize, last: bool },
    Chunk,
    End,
    Reset { reply: Option<Reply> },
}

#[derive(Debug)]
pub struct Session {
    config: Config,
    input: Buffer,
    output: Vec<u8>,
    mode: Mode,
    asked: Option<Asked>,
    /// Asked next, before anything else.
    to_ask: Option<(Ask, Asked)>,
    tls: bool,
    start_tls: bool,
    greeted: bool,
    logged_in: bool,
    /// A message has been begun (`MAIL`).
    mail: bool,
    recipients: usize,
    /// Its bytes so far.
    size: usize,
    /// It's being sent in chunks.
    chunking: bool,
    newlines: Newlines,
    /// Why the message won't be taken, said once it has all come.
    refused: Option<Reply>,
    /// It has all come, and its last piece has been asked about.
    ended: bool,
    errors: u32,
    refusals: u32,
}

impl Session {
    /// A connection just made; `tls` if its handshake has been done (port 465).
    pub fn new(config: Config, tls: bool) -> Session {
        Session {
            config,
            input: Buffer::default(),
            output: Vec::new(),
            mode: Mode::Commands,
            asked: None,
            to_ask: Some((Ask::Connect, Asked::Connect)),
            tls,
            start_tls: false,
            greeted: false,
            logged_in: false,
            mail: false,
            recipients: 0,
            size: 0,
            chunking: false,
            newlines: Newlines::default(),
            refused: None,
            ended: false,
            errors: 0,
            refusals: 0,
        }
    }

    pub fn receive(&mut self, bytes: &[u8]) {
        self.input.push(bytes);
    }

    /// The connection is now TLS: the client starts again, with nothing kept (RFC 3207).
    pub fn tls_started(&mut self) {
        self.input.clear();
        self.tls = true;
        self.greeted = false;
        self.forget();
    }

    pub fn is_tls(&self) -> bool {
        self.tls
    }

    /// A goodbye for a client being sent away: too slow, or the server is stopping.
    pub fn goodbye(text: &str) -> Vec<u8> {
        Reply::new(421, (4, 4, 2), text).encode()
    }

    fn say(&mut self, reply: &Reply) {
        self.output.extend_from_slice(&reply.encode());
    }

    fn forget(&mut self) {
        self.mail = false;
        self.recipients = 0;
        self.size = 0;
        self.chunking = false;
        self.newlines = Newlines::default();
        self.refused = None;
    }

    /// What to do next.
    #[allow(clippy::should_implement_trait)] // the machine's next step, not an iterator's next item
    pub fn next(&mut self) -> Action {
        loop {
            if let Some((ask, asked)) = self.to_ask.take() {
                self.asked = Some(asked);
                return Action::Ask(ask);
            }
            debug_assert!(self.asked.is_none(), "asked, and not answered");
            // Replies wait while there's input left, so pipelined commands share a packet.
            let more = match &mut self.mode {
                Mode::Closing => {
                    if self.output.is_empty() {
                        return Action::Close;
                    }
                    false
                }
                _ if self.start_tls => false,
                Mode::Data(decoder) => {
                    let mut out = Vec::new();
                    let end = decoder.decode(self.input.rest(), &mut out);
                    let bare = decoder.has_bare_newline();
                    let n = end.unwrap_or(self.input.rest().len());
                    self.input.used(n);
                    if end.is_some() {
                        self.mode = Mode::Commands;
                    }
                    self.take(out, bare, end.is_some());
                    n > 0
                }
                Mode::Chunk { left, last } => {
                    let n = self.input.rest().len().min(*left);
                    let (left, last) = (*left - n, *last);
                    let bytes = self.input.rest()[..n].to_vec();
                    self.input.used(n);
                    self.mode = if left == 0 { Mode::Commands } else { Mode::Chunk { left, last } };
                    self.newlines.look(&bytes);
                    let bare = left == 0 && last && self.newlines.bare();
                    self.take(bytes, bare, left == 0 && last);
                    if left == 0 && !last {
                        // Each chunk has its reply; a refused one's is the refusal.
                        let reply = self.refused.clone().unwrap_or_else(|| Reply::ok("Chunk taken"));
                        self.say(&reply);
                    }
                    n > 0 || left == 0
                }
                Mode::Commands | Mode::Login(_) => match self.input.line() {
                    Some(line) => {
                        self.line(line);
                        true
                    }
                    None => false,
                },
            };
            if more || self.to_ask.is_some() {
                continue;
            }
            if !self.output.is_empty() {
                return Action::Send(std::mem::take(&mut self.output));
            }
            if self.start_tls {
                self.start_tls = false;
                return Action::StartTls;
            }
            return Action::Read;
        }
    }

    /// Some of the message has come, and perhaps the last of it.
    fn take(&mut self, bytes: Vec<u8>, bare: bool, end: bool) {
        self.size = self.size.saturating_add(bytes.len());
        let refuse = if self.size > self.config.max_size {
            Some(Reply::new(552, (5, 3, 4), format!("The message is larger than {} bytes", self.config.max_size)))
        } else if bare {
            Some(Reply::new(554, (5, 6, 0), "The message has bare CR or LF characters"))
        } else {
            None
        };
        if self.refused.is_none() {
            self.refused = refuse;
        }
        if let Some(reply) = &self.refused {
            if end {
                self.to_ask = Some((Ask::Reset, Asked::Reset { reply: Some(reply.clone()) }));
            }
        } else if end {
            // The last piece goes first, then the end is asked about.
            self.to_ask = Some(if bytes.is_empty() { (Ask::End, Asked::End) } else { (Ask::Chunk(bytes), Asked::Chunk) });
            self.ended = true;
        } else if !bytes.is_empty() {
            self.to_ask = Some((Ask::Chunk(bytes), Asked::Chunk));
        }
    }

    /// The mail server's answer to what was last asked.
    pub fn answer(&mut self, answer: Answer) {
        let Some(asked) = self.asked.take() else { return };
        let (yes, said) = match answer {
            Answer::Yes => (true, None),
            Answer::Say(r) => (r.is_ok(), Some(r)),
        };
        let or = |usual: Reply| said.clone().unwrap_or(usual);
        match asked {
            Asked::Connect => {
                let reply = or(Reply::plain(220, format!("{} ESMTP", self.config.hostname)));
                self.say(&reply);
                if !yes {
                    self.mode = Mode::Closing;
                }
            }
            Asked::Helo { extended } => {
                if yes {
                    self.greeted = true;
                    self.forget();
                    let reply = if extended { self.extensions() } else { Reply::plain(250, self.config.hostname.clone()) };
                    self.say(&reply);
                } else {
                    self.say(&said.expect("a no has a reply"));
                }
            }
            Asked::Login => {
                self.logged_in = yes;
                if !yes {
                    self.errors += 1;
                }
                self.say(&or(Reply::new(235, (2, 7, 0), "Logged in")));
                self.count_errors();
            }
            Asked::Mail => {
                self.forget();
                self.mail = yes;
                self.say(&or(Reply::new(250, (2, 1, 0), "Ok")));
            }
            Asked::Rcpt => {
                if yes {
                    self.recipients += 1;
                } else {
                    self.refusals += 1;
                }
                self.say(&or(Reply::new(250, (2, 1, 5), "Ok")));
                if self.refusals >= MAX_REFUSED {
                    self.say(&Reply::new(421, (4, 7, 0), "Too many recipients refused"));
                    self.mode = Mode::Closing;
                }
            }
            Asked::Data => {
                if yes {
                    self.mode = Mode::Data(DataDecoder::default());
                    self.say(&Reply::plain(354, "Send the message, ending with <CRLF>.<CRLF>"));
                } else {
                    self.say(&said.expect("a no has a reply"));
                }
            }
            Asked::FirstChunk { size, last } => {
                self.chunking = true;
                // Refused or not, the chunk comes: it's read either way.
                self.refused = said.filter(|_| !yes);
                self.mode = Mode::Chunk { left: size, last };
            }
            Asked::Chunk => {
                if !yes {
                    self.refused = said;
                }
                if std::mem::take(&mut self.ended) {
                    self.to_ask = Some(match &self.refused {
                        Some(r) => (Ask::Reset, Asked::Reset { reply: Some(r.clone()) }),
                        None => (Ask::End, Asked::End),
                    });
                }
            }
            Asked::End => {
                self.ended = false;
                self.say(&or(Reply::ok("Taken")));
                self.forget();
            }
            Asked::Reset { reply } => {
                self.ended = false;
                self.forget();
                if let Some(reply) = reply {
                    self.say(&reply);
                }
            }
        }
    }

    fn extensions(&self) -> Reply {
        let mut lines = vec![self.config.hostname.clone(), "PIPELINING".into(), format!("SIZE {}", self.config.max_size)];
        lines.extend(["8BITMIME", "SMTPUTF8", "ENHANCEDSTATUSCODES", "DSN", "CHUNKING"].map(String::from));
        if self.config.starttls && !self.tls {
            lines.push("STARTTLS".into());
        }
        if self.config.kind == Kind::Submission && self.tls {
            lines.push("AUTH PLAIN LOGIN".into());
        }
        Reply::plain(250, lines.join("\n"))
    }

    fn error(&mut self, reply: Reply) {
        self.say(&reply);
        self.errors += 1;
        self.count_errors();
    }

    fn count_errors(&mut self) {
        if self.errors >= MAX_ERRORS {
            self.say(&Reply::new(421, (4, 7, 0), "Too many errors"));
            self.mode = Mode::Closing;
        }
    }

    fn line(&mut self, line: Result<Vec<u8>, LineError>) {
        let line = match line {
            Ok(line) => line,
            Err(LineError::TooLong) => {
                self.say(&Reply::new(500, (5, 5, 2), "The line is too long"));
                self.mode = Mode::Closing;
                return;
            }
            Err(LineError::BadEnding) => return self.error(Reply::new(500, (5, 5, 2), "Lines must end with CRLF")),
        };
        if let Mode::Login(step) = std::mem::replace(&mut self.mode, Mode::Commands) {
            return self.login_step(step, &line);
        }
        self.command(&line);
    }

    fn command(&mut self, line: &[u8]) {
        // The parser takes a domainless <postmaster> for <>, so it's looked for first.
        if let Some(rest) = postmaster(line) {
            let mut as_if = b"RCPT TO:<postmaster@localhost>".to_vec();
            as_if.extend_from_slice(rest);
            return match parse(&as_if) {
                Ok(Request::Rcpt { to }) => self.rcpt(Mailbox::Postmaster, to.flags, to.orcpt),
                _ => self.error(Reply::new(501, (5, 5, 4), "Bad parameters")),
            };
        }
        let request = match parse(line) {
            Ok(r) => r,
            Err(e) => {
                let reply = match e {
                    Error::InvalidSenderAddress => Reply::new(501, (5, 1, 7), "Not an address"),
                    Error::InvalidRecipientAddress => Reply::new(501, (5, 1, 3), "Not an address"),
                    Error::SyntaxError { syntax } => Reply::new(501, (5, 5, 2), format!("Expected: {syntax}")),
                    Error::InvalidParameter { param } => Reply::new(501, (5, 5, 4), format!("Bad parameter: {param}")),
                    Error::UnsupportedParameter { .. } => Reply::new(555, (5, 5, 4), "Parameter not supported"),
                    _ => Reply::new(500, (5, 5, 1), "Command not recognised"),
                };
                return self.error(reply);
            }
        };
        match request {
            Request::Ehlo { host } => self.to_ask = Some((Ask::Helo(host), Asked::Helo { extended: true })),
            Request::Helo { host } => self.to_ask = Some((Ask::Helo(host), Asked::Helo { extended: false })),
            Request::StartTls if self.tls => self.error(Reply::new(503, (5, 5, 1), "TLS is on already")),
            Request::StartTls if !self.config.starttls => self.error(Reply::new(502, (5, 5, 1), "TLS isn't available")),
            Request::StartTls => {
                // Anything sent after the command, before the handshake, could have been put
                // there by someone in the middle.
                self.input.clear();
                self.say(&Reply::new(220, (2, 0, 0), "Go ahead"));
                self.start_tls = true;
                if self.mail {
                    self.to_ask = Some((Ask::Reset, Asked::Reset { reply: None }));
                }
            }
            Request::Auth { mechanism, initial_response } => self.login(mechanism, &initial_response),
            Request::Mail { from } => {
                if !self.greeted {
                    return self.error(Reply::new(503, (5, 5, 1), "Say EHLO first"));
                }
                if self.config.kind == Kind::Submission && !self.logged_in {
                    let text = if self.tls { "Log in first" } else { "Start TLS, then log in" };
                    return self.error(Reply::new(530, (5, 7, 0), text));
                }
                if self.mail {
                    return self.error(Reply::new(503, (5, 5, 1), "A message is begun already"));
                }
                let utf8 = from.flags & MAIL_SMTPUTF8 != 0;
                let address = match from.address.as_str() {
                    "" => None,
                    a => match Address::unquoted(a) {
                        Ok(a) if a.needs_utf8() && !utf8 => return self.error(Reply::new(553, (5, 6, 7), "That address needs SMTPUTF8")),
                        Ok(a) => Some(a),
                        Err(_) => return self.error(Reply::new(501, (5, 1, 7), "Not an address")),
                    },
                };
                if from.size > self.config.max_size {
                    self.say(&Reply::new(552, (5, 3, 4), format!("At most {} bytes", self.config.max_size)));
                    return;
                }
                let ret = match from.flags {
                    f if f & MAIL_RET_FULL != 0 => Some(Return::Full),
                    f if f & MAIL_RET_HDRS != 0 => Some(Return::Headers),
                    _ => None,
                };
                let eight_bit = from.flags & MAIL_BODY_8BITMIME != 0;
                let sender = Sender { address, size: (from.size > 0).then_some(from.size), eight_bit, utf8, ret, envelope_id: from.env_id };
                self.to_ask = Some((Ask::Mail(sender), Asked::Mail));
            }
            Request::Rcpt { to } => match Address::unquoted(&to.address) {
                Ok(a) => self.rcpt(Mailbox::Address(a), to.flags, to.orcpt),
                Err(_) => self.error(Reply::new(501, (5, 1, 3), "Not an address")),
            },
            Request::Data if self.chunking => self.error(Reply::new(503, (5, 5, 1), "The message is being sent in chunks")),
            Request::Data if !self.mail => self.error(Reply::new(503, (5, 5, 1), "Say MAIL first")),
            Request::Data if self.recipients == 0 => self.error(Reply::new(554, (5, 5, 1), "No recipients")),
            Request::Data => self.to_ask = Some((Ask::Data, Asked::Data)),
            Request::Bdat { chunk_size, is_last } => {
                if self.chunking {
                    self.mode = Mode::Chunk { left: chunk_size, last: is_last };
                } else if !self.mail || self.recipients == 0 {
                    // The chunk is on its way all the same, and mustn't be read as commands.
                    self.chunking = true;
                    self.refused = Some(Reply::new(503, (5, 5, 1), "Say MAIL and RCPT first"));
                    self.errors += 1;
                    self.mode = Mode::Chunk { left: chunk_size, last: is_last };
                } else {
                    self.to_ask = Some((Ask::Data, Asked::FirstChunk { size: chunk_size, last: is_last }));
                }
            }
            Request::Rset => self.to_ask = Some((Ask::Reset, Asked::Reset { reply: Some(Reply::ok("Ok")) })),
            Request::Noop { .. } => self.say(&Reply::ok("Ok")),
            Request::Vrfy { .. } => self.say(&Reply::new(252, (2, 5, 2), "Send it, and see")),
            Request::Help { .. } => self.say(&Reply::new(214, (2, 0, 0), "See RFC 5321")),
            Request::Quit => {
                self.say(&Reply::new(221, (2, 0, 0), "Bye"));
                self.mode = Mode::Closing;
            }
            _ => self.error(Reply::new(502, (5, 5, 1), "Command not supported")),
        }
    }

    fn rcpt(&mut self, mailbox: Mailbox, flags: u64, original: Option<String>) {
        if !self.mail {
            return self.error(Reply::new(503, (5, 5, 1), "Say MAIL first"));
        }
        if self.chunking {
            return self.error(Reply::new(503, (5, 5, 1), "The message is being sent"));
        }
        if self.recipients >= self.config.max_recipients {
            return self.say(&Reply::new(452, (4, 5, 3), "Too many recipients: send the rest separately"));
        }
        let has = |f: u64| flags & f != 0;
        let any = has(RCPT_NOTIFY_SUCCESS | RCPT_NOTIFY_FAILURE | RCPT_NOTIFY_DELAY | RCPT_NOTIFY_NEVER);
        let notify = if any { Notify { success: has(RCPT_NOTIFY_SUCCESS), failure: has(RCPT_NOTIFY_FAILURE), delay: has(RCPT_NOTIFY_DELAY) } } else { Notify::default() };
        self.to_ask = Some((Ask::Rcpt(Recipient { mailbox, notify, original }), Asked::Rcpt));
    }

    fn login(&mut self, mechanism: u64, initial: &str) {
        if self.config.kind != Kind::Submission {
            return self.error(Reply::new(502, (5, 5, 1), "Nobody logs in on this port"));
        }
        if !self.tls {
            // The password may have been sent already, in the clear; at least it's never used.
            return self.error(Reply::new(538, (5, 7, 11), "Start TLS first"));
        }
        if self.logged_in || self.mail || !self.greeted {
            return self.error(Reply::new(503, (5, 5, 1), "Not now"));
        }
        let (step, prompt) = match mechanism {
            AUTH_PLAIN => (LoginStep::Plain, ""),
            AUTH_LOGIN => (LoginStep::LoginName, "VXNlcm5hbWU6"), // "Username:"
            _ => return self.error(Reply::new(504, (5, 5, 4), "Use PLAIN or LOGIN")),
        };
        if initial.is_empty() {
            self.say(&Reply::plain(334, prompt));
            self.mode = Mode::Login(step);
        } else {
            self.login_step(step, initial.as_bytes());
        }
    }

    fn login_step(&mut self, step: LoginStep, line: &[u8]) {
        if line == b"*" {
            return self.say(&Reply::new(501, (5, 7, 0), "Cancelled"));
        }
        let decoded = if line == b"=" { Ok(Vec::new()) } else { STANDARD.decode(line) };
        let Some(text) = decoded.ok().and_then(|b| String::from_utf8(b).ok()) else {
            return self.error(Reply::new(501, (5, 5, 2), "Not base64"));
        };
        let credentials = match step {
            LoginStep::LoginName => {
                self.say(&Reply::plain(334, "UGFzc3dvcmQ6")); // "Password:"
                self.mode = Mode::Login(LoginStep::LoginPassword(text));
                return;
            }
            LoginStep::LoginPassword(username) => Credentials { username, password: text },
            // An identity to act as, the name, and the password (RFC 4616).
            LoginStep::Plain => match text.split('\0').collect::<Vec<_>>()[..] {
                [act_as, username, password] if act_as.is_empty() || act_as == username => {
                    Credentials { username: username.into(), password: password.into() }
                }
                _ => return self.error(Reply::new(501, (5, 5, 2), "Not what PLAIN sends")),
            },
        };
        self.to_ask = Some((Ask::Login(credentials), Asked::Login));
    }
}

fn parse(line: &[u8]) -> Result<Request<String>, Error> {
    let mut bytes = line.to_vec();
    bytes.extend_from_slice(b"\r\n");
    let mut left = bytes.iter();
    Request::parse(&mut left).map(Request::into_owned)
}

/// What follows `RCPT TO:<postmaster>`, if that's how `line` starts.
fn postmaster(line: &[u8]) -> Option<&[u8]> {
    const START: &[u8] = b"RCPT TO:<postmaster>";
    (line.len() >= START.len() && line[..START.len()].eq_ignore_ascii_case(START)).then(|| &line[START.len()..])
}
