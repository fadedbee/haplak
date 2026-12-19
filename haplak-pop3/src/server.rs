//! Serving POP3 connections: [`serve`] reads commands, keeps the session's listing, and asks a
//! [`Server`] to log people in and a [`Maildrop`] for their messages.

use crate::core::command::{Command, LONGEST, Wrong, parse};
use crate::core::listing::Listing;
use crate::core::reply::{self, err, multiline, ok};
use crate::stream::Stream;
use base64::Engine;
use std::future::Future;
use std::io;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::time::timeout;
use tokio_rustls::rustls::ServerConfig;

pub use crate::core::listing::Item;

/// Why a login was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// The name or password is wrong.
    Wrong,
    /// Too many have been wrong from the client's network.
    LockedOut,
    /// The store can't be reached just now.
    Unavailable,
}

/// The store can't be reached just now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unavailable;

/// Who may log in. One for all connections.
pub trait Server: Send + Sync + 'static {
    type Maildrop: Maildrop;

    /// Logs someone in, from `client`, with their address and a password.
    fn login(&self, client: IpAddr, username: &str, password: &str) -> impl Future<Output = Result<Self::Maildrop, Refused>> + Send;
}

/// One logged-in account's inbox, for one connection.
pub trait Maildrop: Send {
    /// The messages, the oldest first, as the session begins.
    fn list(&mut self) -> impl Future<Output = Result<Vec<Item>, Unavailable>> + Send;
    /// A message's bytes: `None` if it has gone since.
    fn message(&mut self, uid: &str) -> impl Future<Output = Result<Option<Vec<u8>>, Unavailable>> + Send;
    /// At QUIT: deletes these, and marks these others read, together.
    fn quit(&mut self, delete: Vec<String>, read: Vec<String>) -> impl Future<Output = Result<(), Unavailable>> + Send;
    /// Whether the login still holds (its app password hasn't been taken back, say).
    fn still(&mut self) -> impl Future<Output = bool> + Send;
}

/// How TLS is offered on a port.
#[derive(Clone)]
pub enum Tls {
    /// From the first byte (995).
    Implicit(Arc<ServerConfig>),
    /// After STLS (110).
    Starttls(Arc<ServerConfig>),
    /// Not at all: only for tests.
    None,
}

#[derive(Clone, Debug, Default)]
pub struct Config {
    /// Let people log in without TLS: only for tests.
    pub plain_login: bool,
}

/// How long to wait for a client.
#[derive(Clone, Copy, Debug)]
pub struct Timeouts {
    /// Before it has logged in.
    pub login: Duration,
    /// For its next command once it has (RFC 1939 asks for at least ten minutes).
    pub idle: Duration,
    pub handshake: Duration,
}

impl Default for Timeouts {
    fn default() -> Timeouts {
        Timeouts { login: Duration::from_secs(60), idle: Duration::from_secs(600), handshake: Duration::from_secs(30) }
    }
}

/// Wrong logins before a connection is closed.
const MAX_FAILURES: u32 = 3;

struct Session<'a, S: Server> {
    server: &'a S,
    config: &'a Config,
    client: IpAddr,
    tls: bool,
    starttls: bool,
    user: Option<String>,
    drop: Option<(S::Maildrop, Listing)>,
    failures: u32,
}

/// What the read loop does after a command.
enum Next {
    Go,
    /// Say this, and go on.
    Say(Vec<u8>),
    /// Say this, and close.
    End(Vec<u8>),
    StartTls,
    /// Wait for a SASL PLAIN response.
    Plain,
}

/// Serves one connection until the client leaves, is sent away, or is too slow.
pub async fn serve<T, S>(stream: T, client: IpAddr, tls: Tls, config: &Config, timeouts: Timeouts, server: &S) -> io::Result<()>
where
    T: AsyncRead + AsyncWrite + Unpin + Send,
    S: Server,
{
    let mut stream = Stream::Plain(stream);
    if let Tls::Implicit(c) = &tls {
        timeout(timeouts.handshake, stream.accept(c.clone())).await??;
    }
    let mut session = Session { server, config, client, tls: stream.is_tls(), starttls: matches!(tls, Tls::Starttls(_)), user: None, drop: None, failures: 0 };
    let mut reader = BufReader::new(stream);
    reader.get_mut().write_all(&ok("POP3 ready")).await?;
    loop {
        let wait = if session.drop.is_some() { timeouts.idle } else { timeouts.login };
        let line = match timeout(wait, read_line(&mut reader)).await {
            Err(_) => return say(&mut reader, &err(None, "Too slow")).await,
            Ok(Ok(Some(line))) => line,
            Ok(Ok(None)) => return Ok(()),
            Ok(Err(e)) if e.kind() == io::ErrorKind::InvalidData => return say(&mut reader, &err(None, "Line too long")).await,
            Ok(Err(e)) => return Err(e),
        };
        let next = match parse(&line) {
            Ok(command) => session.command(command).await,
            Err(Wrong::Unknown) => Next::Say(err(None, "Unknown command")),
            Err(Wrong::Arguments) => Next::Say(err(None, "Wrong arguments")),
        };
        match next {
            Next::Go => {}
            Next::Say(bytes) => reader.get_mut().write_all(&bytes).await?,
            Next::End(bytes) => return say(&mut reader, &bytes).await,
            Next::StartTls => {
                reader.get_mut().write_all(&ok("Begin TLS")).await?;
                reader.get_mut().flush().await?;
                // Nothing sent before the handshake counts after it.
                let mut stream = reader.into_inner();
                timeout(timeouts.handshake, stream.accept(match &tls {
                    Tls::Starttls(c) => c.clone(),
                    _ => return Ok(()),
                }))
                .await??;
                session.tls = true;
                reader = BufReader::new(stream);
            }
            Next::Plain => {
                reader.get_mut().write_all(b"+ \r\n").await?;
                reader.get_mut().flush().await?;
                let Ok(Ok(Some(response))) = timeout(timeouts.login, read_line(&mut reader)).await else { return Ok(()) };
                let next = if response == "*" { Next::Say(err(None, "Cancelled")) } else { session.plain(&response).await };
                match next {
                    Next::Say(bytes) => reader.get_mut().write_all(&bytes).await?,
                    Next::End(bytes) => return say(&mut reader, &bytes).await,
                    _ => {}
                }
            }
        }
        reader.get_mut().flush().await?;
    }
}

/// A line, without its line end: `None` at the end of the stream.
async fn read_line<R: AsyncRead + Unpin>(reader: &mut BufReader<R>) -> io::Result<Option<String>> {
    let mut bytes = Vec::new();
    (&mut *reader).take(LONGEST as u64 + 2).read_until(b'\n', &mut bytes).await?;
    if bytes.is_empty() {
        return Ok(None);
    }
    if bytes.last() != Some(&b'\n') {
        return Err(io::ErrorKind::InvalidData.into());
    }
    while matches!(bytes.last(), Some(b'\n' | b'\r')) {
        bytes.pop();
    }
    Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
}

async fn say<T: AsyncRead + AsyncWrite + Unpin>(reader: &mut BufReader<Stream<T>>, bytes: &[u8]) -> io::Result<()> {
    let _ = timeout(Duration::from_secs(5), async {
        reader.get_mut().write_all(bytes).await?;
        reader.get_mut().shutdown().await
    })
    .await;
    Ok(())
}

impl<S: Server> Session<'_, S> {
    fn may_log_in(&self) -> bool {
        self.tls || self.config.plain_login
    }

    fn capabilities(&self) -> Vec<String> {
        let mut all: Vec<String> = ["TOP", "UIDL", "RESP-CODES", "AUTH-RESP-CODE", "PIPELINING", "UTF8", "EXPIRE NEVER", "IMPLEMENTATION haplak-pop3"].map(String::from).to_vec();
        if self.drop.is_none() {
            if self.may_log_in() {
                all.push("USER".into());
                all.push("SASL PLAIN".into());
            }
            if self.starttls && !self.tls {
                all.push("STLS".into());
            }
        }
        all
    }

    async fn command(&mut self, command: Command) -> Next {
        if let Some((maildrop, _)) = self.drop.as_mut()
            && !maildrop.still().await
        {
            return Next::End(err(Some("SYS/PERM"), "This login no longer holds"));
        }
        match (command, self.drop.is_some()) {
            (Command::Capa, _) => Next::Say(multiline("Capabilities follow", &self.capabilities())),
            (Command::Quit, false) => Next::End(ok("Bye")),
            (Command::Quit, true) => {
                let (mut maildrop, listing) = self.drop.take().expect("logged in");
                match maildrop.quit(listing.to_delete(), listing.to_mark_read()).await {
                    Ok(()) => Next::End(ok("Bye")),
                    Err(Unavailable) => Next::End(err(Some("SYS/TEMP"), "Nothing was deleted: try again later")),
                }
            }
            (Command::Utf8, _) => Next::Say(ok("UTF-8 it is")),
            (Command::Stls, false) if self.starttls && !self.tls => Next::StartTls,
            (Command::Stls, _) => Next::Say(err(None, "STLS isn't offered now")),
            (Command::User(_) | Command::Pass(_) | Command::Auth(..), false) if !self.may_log_in() => Next::Say(err(Some("AUTH"), "Use STLS first")),
            (Command::User(name), false) => {
                self.user = Some(name);
                Next::Say(ok("And the password?"))
            }
            (Command::Pass(password), false) => match self.user.take() {
                Some(user) => self.log_in(&user, &password).await,
                None => Next::Say(err(None, "USER first")),
            },
            (Command::Auth(None, _), false) => Next::Say(multiline("Mechanisms follow", &["PLAIN".into()])),
            (Command::Auth(Some(m), initial), false) if m == "PLAIN" => match initial {
                Some(i) if i == "=" => self.plain("").await,
                Some(i) => self.plain(&i).await,
                None => Next::Plain,
            },
            (Command::Auth(..), false) => Next::Say(err(None, "Only PLAIN is offered")),
            (_, false) => Next::Say(err(None, "Log in first")),
            (Command::User(_) | Command::Pass(_) | Command::Auth(..), true) => Next::Say(err(None, "Already logged in")),
            (command, true) => self.transaction(command).await,
        }
    }

    async fn log_in(&mut self, user: &str, password: &str) -> Next {
        match self.server.login(self.client, user, password).await {
            Ok(mut maildrop) => match maildrop.list().await {
                Ok(items) => {
                    let listing = Listing::new(items);
                    let (n, size) = listing.stat();
                    self.drop = Some((maildrop, listing));
                    Next::Say(ok(&format!("{n} messages ({size} octets)")))
                }
                Err(Unavailable) => Next::Say(err(Some("SYS/TEMP"), "Try again in a moment")),
            },
            Err(Refused::Unavailable) => Next::Say(err(Some("SYS/TEMP"), "Try again in a moment")),
            Err(Refused::LockedOut) => Next::End(err(Some("AUTH"), "Too many wrong passwords: try again later")),
            Err(Refused::Wrong) => {
                self.failures += 1;
                let no = err(Some("AUTH"), "The address or app password is wrong");
                if self.failures >= MAX_FAILURES { Next::End(no) } else { Next::Say(no) }
            }
        }
    }

    /// SASL PLAIN, in base 64: `authzid NUL authcid NUL password`.
    async fn plain(&mut self, encoded: &str) -> Next {
        let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(encoded.trim()) else { return Next::Say(err(None, "That isn't base 64")) };
        let parts: Vec<&[u8]> = bytes.split(|b| *b == 0).collect();
        let [authz, user, password] = parts.as_slice() else { return Next::Say(err(None, "That isn't SASL PLAIN")) };
        let (user, password) = (String::from_utf8_lossy(user).into_owned(), String::from_utf8_lossy(password).into_owned());
        if !authz.is_empty() && !authz.eq_ignore_ascii_case(user.as_bytes()) {
            return Next::Say(err(Some("AUTH"), "Logging in as another isn't allowed"));
        }
        self.log_in(&user, &password).await
    }

    async fn transaction(&mut self, command: Command) -> Next {
        let (maildrop, listing) = self.drop.as_mut().expect("logged in");
        let none = || Next::Say(err(None, "There is no such message"));
        match command {
            Command::Stat => {
                let (n, size) = listing.stat();
                Next::Say(ok(&format!("{n} {size}")))
            }
            Command::Noop => Next::Say(ok("")),
            Command::Rset => {
                listing.reset();
                let (n, size) = listing.stat();
                Next::Say(ok(&format!("{n} messages ({size} octets)")))
            }
            Command::List(Some(n)) => match listing.get(n) {
                Ok(item) => Next::Say(ok(&format!("{n} {}", item.size))),
                Err(_) => none(),
            },
            Command::List(None) => {
                let (count, size) = listing.stat();
                let lines: Vec<String> = listing.live().map(|(n, item)| format!("{n} {}", item.size)).collect();
                Next::Say(multiline(&format!("{count} messages ({size} octets)"), &lines))
            }
            Command::Uidl(Some(n)) => match listing.get(n) {
                Ok(item) => Next::Say(ok(&format!("{n} {}", item.uid))),
                Err(_) => none(),
            },
            Command::Uidl(None) => {
                let lines: Vec<String> = listing.live().map(|(n, item)| format!("{n} {}", item.uid)).collect();
                Next::Say(multiline("", &lines))
            }
            Command::Dele(n) => match listing.delete(n) {
                Ok(()) => Next::Say(ok(&format!("Message {n} will be deleted"))),
                Err(_) => none(),
            },
            Command::Retr(n) | Command::Top(n, _) => {
                let Ok(item) = listing.get(n) else { return none() };
                let uid = item.uid.clone();
                match maildrop.message(&uid).await {
                    Ok(Some(bytes)) => {
                        listing.retrieved(n);
                        let (first, body) = match command {
                            Command::Top(_, lines) => ("Top of message follows".to_string(), reply::top(&bytes, lines)),
                            _ => (format!("{} octets", bytes.len()), &bytes[..]),
                        };
                        let mut out = ok(&first);
                        out.extend(reply::message(body));
                        Next::Say(out)
                    }
                    Ok(None) => Next::Say(err(None, "That message has been deleted elsewhere")),
                    Err(Unavailable) => Next::Say(err(Some("SYS/TEMP"), "Try again in a moment")),
                }
            }
            _ => Next::Go,
        }
    }
}
