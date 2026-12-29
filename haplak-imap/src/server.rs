//! Serving IMAP connections: [`serve`] reads commands with imap-codec, keeps the session's
//! state, and asks a [`Server`] to log people in and a [`Store`] for their mail.

use crate::pure::input::Input;
use crate::pure::mime;
use crate::pure::names::{self, SEPARATOR};
use crate::pure::search::{Candidate, matches_all, needs_message};
use crate::pure::selected::{NoSuchMessage, Selected, Told, uid_ranges};
use crate::pure::types::{Changes, Flags, MailboxInfo, Meta, Op, apply};
use crate::stream::Stream;
use chrono::{DateTime as Chrono, FixedOffset};
use imap_codec::fragmentizer::{FragmentInfo, LiteralAnnouncement};
use imap_codec::imap_types::IntoStatic;
use imap_codec::imap_types::auth::{AuthMechanism, AuthenticateData};
use imap_codec::imap_types::command::{Command, CommandBody, FetchModifier, SelectParameter, StoreModifier};
use imap_codec::imap_types::core::{AString, Atom, IString, LiteralMode, QuotedChar, Tag, Text, Vec1};
use imap_codec::imap_types::datetime::DateTime;
use imap_codec::imap_types::extensions::binary::LiteralOrLiteral8;
use imap_codec::imap_types::extensions::namespace::Namespace;
use imap_codec::imap_types::extensions::quota::{QuotaGet, Resource};
use imap_codec::imap_types::extensions::uidplus::{UidElement, UidSet};
use imap_codec::imap_types::extensions::utf8::Utf8Kind;
use imap_codec::imap_types::fetch::{MacroOrMessageDataItemNames, MessageDataItem, MessageDataItemName};
use imap_codec::imap_types::flag::{Flag, FlagNameAttribute, FlagPerm, StoreResponse, StoreType};
use imap_codec::imap_types::mailbox::{ListMailbox, Mailbox};
use imap_codec::imap_types::response::{Bye, Capability, Code, CodeOther, Data, Greeting, GreetingKind, Response, Status, StatusBody, StatusKind, Tagged};
use imap_codec::imap_types::search::SearchKey;
use imap_codec::imap_types::sequence::{SeqOrUid, Sequence, SequenceSet};
use imap_codec::imap_types::status::{StatusDataItem, StatusDataItemName};
use imap_codec::{AuthenticateDataCodec, CommandCodec, GreetingCodec, IdleDoneCodec, ResponseCodec, encode::Encoder};
use std::collections::HashSet;
use std::future::Future;
use std::io;
use std::net::IpAddr;
use std::num::{NonZeroU32, NonZeroU64};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::time::timeout;
use tokio_rustls::rustls::ServerConfig;

pub use crate::pure::types;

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

/// Why something couldn't be done.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Problem {
    NoSuchMailbox,
    /// A mailbox of that name is there already.
    Exists,
    /// Not this mailbox (the inbox can't be deleted, say), with why.
    Cannot(String),
    OverQuota,
    TooBig,
    /// The store can't be reached just now.
    Unavailable,
}

/// What a STORE did: the messages changed, and the UIDs of those that had changed since the
/// client's `UNCHANGEDSINCE`, which were left as they were.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Stored {
    pub changed: Vec<Meta>,
    pub modified: Vec<u32>,
}

/// What a COPY or MOVE did: the target's UIDVALIDITY, and each message's UID there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Copied {
    pub uid_validity: u32,
    /// Each message's UID here, and there.
    pub pairs: Vec<(u32, u32)>,
}

/// How much an account holds, and may, in bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Quota {
    pub used: u64,
    pub limit: Option<u64>,
}

type Answer<T> = Result<T, Problem>;

/// Who may log in. One for all connections.
pub trait Server: Send + Sync + 'static {
    type Store: Store;

    /// Logs someone in, from `client`, with their address and a password.
    fn login(&self, client: IpAddr, username: &str, password: &str) -> impl Future<Output = Result<Self::Store, Refused>> + Send;
}

/// One logged-in account's mail, for one connection. Mailbox names are paths in UTF-8, with
/// [`SEPARATOR`] between their parts; the inbox is `INBOX`. A mailbox is named by its
/// UIDVALIDITY once it's open.
pub trait Store: Send {
    fn mailboxes(&mut self) -> impl Future<Output = Answer<Vec<MailboxInfo>>> + Send;
    fn create(&mut self, name: &str) -> impl Future<Output = Answer<()>> + Send;
    fn delete(&mut self, name: &str) -> impl Future<Output = Answer<()>> + Send;
    fn rename(&mut self, from: &str, to: &str) -> impl Future<Output = Answer<()>> + Send;
    /// A mailbox and its messages, to select.
    fn open(&mut self, name: &str) -> impl Future<Output = Answer<(MailboxInfo, Vec<Meta>)>> + Send;
    /// What has happened in a mailbox since `since` (a modseq), and how it is now.
    fn changes(&mut self, mailbox: u32, since: u64) -> impl Future<Output = Answer<(MailboxInfo, Changes)>> + Send;
    /// A message's bytes, as served: `None` if it has gone.
    fn message(&mut self, mailbox: u32, uid: u32) -> impl Future<Output = Answer<Option<Vec<u8>>>> + Send;
    /// Gives messages these flags, all at once, but not those whose modseq is past
    /// `unchanged_since`.
    fn store(&mut self, mailbox: u32, flags: Vec<(u32, Flags)>, unchanged_since: Option<u64>) -> impl Future<Output = Answer<Stored>> + Send;
    /// Copies messages to another mailbox, or with `remove`, moves them.
    fn copy(&mut self, mailbox: u32, uids: Vec<u32>, to: &str, remove: bool) -> impl Future<Output = Answer<Copied>> + Send;
    /// Deletes those of these messages that are still marked `\Deleted`: their UIDs.
    fn expunge(&mut self, mailbox: u32, uids: Vec<u32>) -> impl Future<Output = Answer<Vec<u32>>> + Send;
    /// Adds a message: the mailbox's UIDVALIDITY, and the message's UID. `date` is in seconds
    /// since 1970.
    fn append(&mut self, to: &str, flags: Flags, date: Option<i64>, message: Vec<u8>) -> impl Future<Output = Answer<(u32, u32)>> + Send;
    fn quota(&mut self) -> impl Future<Output = Answer<Quota>> + Send;
    /// Waits until something in the account may have changed.
    fn changed(&mut self) -> impl Future<Output = ()> + Send;
    /// Room for a literal of `bytes` (a message to append), asked for before the client is told
    /// to send it, and given back by dropping it once the command has been carried out. `None`
    /// refuses it, for the client to try later. A store that serves many connections should
    /// limit how much they hold between them.
    fn room(&mut self, bytes: u32) -> Option<Box<dyn Send>> {
        let _ = bytes;
        Some(Box::new(()))
    }
    /// Whether the login still holds (its app password hasn't been taken back, say).
    fn still(&mut self) -> impl Future<Output = bool> + Send;
}

/// How TLS is offered on a port.
#[derive(Clone)]
pub enum Tls {
    /// From the first byte (993).
    Implicit(Arc<ServerConfig>),
    /// After STARTTLS (143).
    Starttls(Arc<ServerConfig>),
    /// Not at all: only for tests. Nobody can log in.
    None,
}

#[derive(Clone, Debug)]
pub struct Config {
    /// The largest message APPEND takes, in bytes.
    pub append_limit: u32,
    /// Let people log in without TLS: only for tests.
    pub plain_login: bool,
}

/// How long to wait for a client.
#[derive(Clone, Copy, Debug)]
pub struct Timeouts {
    /// To log in, in all, from the greeting.
    pub login: Duration,
    /// For its next command once it has (RFC 9051 asks for at least 30 minutes).
    pub idle: Duration,
    /// For more of a command it has begun, a literal included, each time it pauses.
    pub command: Duration,
    /// For a handshake.
    pub handshake: Duration,
    /// Before an IDLE is ended for it, to be begun again.
    pub idle_command: Duration,
    /// To take any more of what it's being sent. A client that has stopped reading is sent away.
    pub write: Duration,
}

impl Default for Timeouts {
    fn default() -> Timeouts {
        Timeouts { login: Duration::from_secs(60), idle: Duration::from_secs(1800), command: Duration::from_secs(60), handshake: Duration::from_secs(30), idle_command: Duration::from_secs(1740), write: Duration::from_secs(60) }
    }
}

/// Wrong logins before a connection is closed.
const MAX_FAILURES: u32 = 3;
/// The longest literal sent without waiting (LITERAL-).
const MAX_NON_SYNC: u32 = 4096;
/// The longest command, but for APPEND's message.
const MAX_COMMAND: u32 = 64 * 1024;
/// The longest before anyone has logged in, literals included.
const BEFORE_LOGIN: u32 = 8 * 1024;
/// How much of an answer waits before it is sent, though the command hasn't ended.
const SEND_AT: usize = 64 * 1024;
/// The longest LIST pattern, in bytes.
const MAX_PATTERN: usize = 1024;

fn text(s: &str) -> Text<'static> {
    Text::try_from(s.to_string()).unwrap_or_else(|_| Text::try_from("...").expect("text"))
}

fn other(code: &str) -> Code<'static> {
    Code::Other(CodeOther::unvalidated(code.as_bytes().to_vec()))
}

fn nz(n: u32) -> NonZeroU32 {
    NonZeroU32::new(n).unwrap_or(NonZeroU32::MIN)
}

fn status(kind: StatusKind, code: Option<Code<'static>>, words: &str) -> StatusBody<'static> {
    StatusBody { kind, code, text: text(words) }
}

/// A set of UIDs, for a response.
fn uid_set(uids: &[u32]) -> Option<SequenceSet> {
    let seqs: Vec<Sequence> = uid_ranges(uids).into_iter().map(|(lo, hi)| if lo == hi { Sequence::Single(SeqOrUid::Value(nz(lo))) } else { Sequence::Range(SeqOrUid::Value(nz(lo)), SeqOrUid::Value(nz(hi))) }).collect();
    Vec1::try_from(seqs).ok().map(SequenceSet)
}

fn uidplus_set(uids: &[u32]) -> Option<UidSet> {
    let all: Vec<UidElement> = uid_ranges(uids).into_iter().map(|(lo, hi)| if lo == hi { UidElement::Single(nz(lo)) } else { UidElement::Range(nz(lo), nz(hi)) }).collect();
    Vec1::try_from(all).ok().map(UidSet)
}

fn date_time(unix_secs: i64) -> DateTime {
    let utc = FixedOffset::east_opt(0).expect("UTC");
    DateTime::unvalidated(Chrono::from_timestamp(unix_secs, 0).unwrap_or_default().with_timezone(&utc))
}

/// What the read loop does after a command.
enum Next {
    Go,
    Logout,
    StartTls,
    Idle(Tag<'static>),
    Authenticate(Tag<'static>),
    /// Whose answer may be large, so that it's sent as it's made.
    Fetch(Box<Fetch>),
    /// Too many wrong logins.
    Close,
}

struct Fetch {
    tag: Tag<'static>,
    set: SequenceSet,
    names: MacroOrMessageDataItemNames<'static>,
    uid: bool,
    modifiers: Vec<FetchModifier>,
}

struct Session<'a, S: Server> {
    server: &'a S,
    config: &'a Config,
    client: IpAddr,
    tls: bool,
    starttls: bool,
    store: Option<S::Store>,
    selected: Option<Selected>,
    condstore: bool,
    qresync: bool,
    utf8: bool,
    failures: u32,
    out: Vec<u8>,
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
    let mut session = Session { server, config, client, tls: stream.is_tls(), starttls: matches!(tls, Tls::Starttls(_)), store: None, selected: None, condstore: false, qresync: false, utf8: false, failures: 0, out: Vec::new() };
    let greeting = Greeting { kind: GreetingKind::Ok, code: Some(Code::Capability(session.capabilities())), text: text("IMAP4rev1 ready") };
    send(&mut stream, &GreetingCodec::default().encode(&greeting).dump(), timeouts).await?;
    let result = run(&mut stream, &tls, &mut session, timeouts).await;
    let _ = timeout(Duration::from_secs(5), stream.shutdown()).await;
    result
}

/// Runs a connection from its greeting to its end.
async fn run<T, S>(stream: &mut Stream<T>, tls: &Tls, session: &mut Session<'_, S>, timeouts: Timeouts) -> io::Result<()>
where
    T: AsyncRead + AsyncWrite + Unpin + Send,
    S: Server,
{
    let mut input = Input::new(BEFORE_LOGIN);
    // One limit for all of it, whatever the client does: it can't be put off by sending a little
    // at a time, by not reading the answers, or by never pausing.
    let logged_in = match timeout(timeouts.login, turns(stream, tls, session, &mut input, timeouts)).await {
        Ok(ended) => ended?,
        Err(_) => return say_bye(stream, "Too slow").await,
    };
    if logged_in {
        input.restart(MAX_COMMAND);
        turns(stream, tls, session, &mut input, timeouts).await?;
    }
    Ok(())
}

/// Reads and answers commands until the connection ends, or the client logs in: whether it has
/// just done so.
async fn turns<T, S>(stream: &mut Stream<T>, tls: &Tls, session: &mut Session<'_, S>, input: &mut Input, timeouts: Timeouts) -> io::Result<bool>
where
    T: AsyncRead + AsyncWrite + Unpin + Send,
    S: Server,
{
    let logging_in = session.store.is_none();
    let most = if logging_in { BEFORE_LOGIN } else { MAX_COMMAND };
    let mut buf = vec![0u8; 64 * 1024];
    // The store's room for this command's literal.
    let mut room = None;
    loop {
        let Some(info) = input.progress() else {
            let wait = if input.begun() { timeouts.command } else { timeouts.idle };
            match timeout(wait, stream.read(&mut buf)).await {
                Err(_) => {
                    say_bye(stream, "Too slow").await?;
                    return Ok(false);
                }
                Ok(Ok(0)) => return Ok(false),
                Ok(Ok(n)) => input.push(&buf[..n]),
                Ok(Err(e)) => return Err(e),
            }
            continue;
        };
        if let FragmentInfo::Line { announcement: Some(LiteralAnnouncement { mode, length }), .. } = info {
            match mode {
                LiteralMode::Sync => match session.make_room(input, length) {
                    Ok(made) => {
                        room = made.or(room);
                        send(stream, b"+ OK\r\n", timeouts).await?;
                    }
                    Err((code, why)) => {
                        let Some(tag) = input.command().decode_tag().map(|t| t.into_static()) else {
                            say_bye(stream, why).await?;
                            return Ok(false);
                        };
                        send(stream, &encode(&tagged(tag, status(StatusKind::No, Some(code), why))), timeouts).await?;
                        input.restart(most);
                        room = None;
                    }
                },
                // A client that sends a large literal without waiting can't be stopped: it is
                // sent away.
                LiteralMode::NonSync if length > MAX_NON_SYNC => {
                    say_bye(stream, "Literal too large").await?;
                    return Ok(false);
                }
                LiteralMode::NonSync => {}
            }
            continue;
        }
        if !input.command().is_message_complete() {
            continue;
        }
        let decoded = input.command().decode_message(&CommandCodec::default()).map(|c| c.into_static()).map_err(|_| ());
        let tag = input.command().decode_tag().map(|t| t.into_static());
        // Not kept twice while it's carried out.
        input.restart(most);
        let next = match (decoded, tag) {
            (Ok(command), _) => session.command(command).await,
            (Err(()), Some(tag)) => {
                session.bad(tag, "That isn't a command I understand");
                Next::Go
            }
            (Err(()), None) => {
                session.say(untagged(StatusKind::Bad, None, "That isn't a command I understand"));
                Next::Go
            }
        };
        room = None;
        session.send_out(stream, timeouts).await?;
        match next {
            Next::Go => {}
            Next::Fetch(fetch) => {
                session.fetch(*fetch, stream, timeouts).await?;
                session.send_out(stream, timeouts).await?;
            }
            Next::Logout | Next::Close => return Ok(false),
            Next::StartTls => {
                let Tls::Starttls(config) = tls else { return Ok(false) };
                timeout(timeouts.handshake, stream.accept(config.clone())).await??;
                session.tls = true;
                // Nothing sent before the handshake counts after it.
                *input = Input::new(most);
            }
            Next::Authenticate(tag) => {
                send(stream, b"+ \r\n", timeouts).await?;
                while !input.complete() {
                    match stream.read(&mut buf).await? {
                        0 => return Ok(false),
                        n => input.push(&buf[..n]),
                    }
                }
                let data = input.command().decode_message(&AuthenticateDataCodec::default()).map(|d| d.into_static()).ok();
                input.restart(most);
                let next = match data {
                    Some(AuthenticateData::Continue(bytes)) => session.plain(tag, bytes.declassify().clone()).await,
                    Some(AuthenticateData::Cancel) => {
                        session.bad(tag, "Cancelled");
                        Next::Go
                    }
                    None => {
                        session.bad(tag, "That isn't base 64");
                        Next::Go
                    }
                };
                session.send_out(stream, timeouts).await?;
                if matches!(next, Next::Close) {
                    return Ok(false);
                }
            }
            Next::Idle(tag) => {
                send(stream, b"+ idling\r\n", timeouts).await?;
                let began = tokio::time::Instant::now();
                while !input.complete() {
                    let left = timeouts.idle_command.saturating_sub(began.elapsed());
                    let store = session.store.as_mut().expect("logged in");
                    tokio::select! {
                        read = stream.read(&mut buf) => match read? {
                            0 => return Ok(false),
                            n => input.push(&buf[..n]),
                        },
                        () = store.changed() => {
                            session.refresh(true).await;
                        }
                        () = tokio::time::sleep(left) => {
                            say_bye(stream, "Idled too long").await?;
                            return Ok(false);
                        }
                    }
                    session.send_out(stream, timeouts).await?;
                }
                let done = input.command().decode_message(&IdleDoneCodec::default()).is_ok();
                input.restart(most);
                if done { session.ok(tag, "IDLE ended") } else { session.bad(tag, "Expected DONE") }
                session.send_out(stream, timeouts).await?;
            }
        }
        if logging_in && session.store.is_some() {
            return Ok(true);
        }
    }
}

/// Sends the client something, for as long as it goes on taking it.
async fn send<T: AsyncRead + AsyncWrite + Unpin>(stream: &mut Stream<T>, mut bytes: &[u8], timeouts: Timeouts) -> io::Result<()> {
    while !bytes.is_empty() {
        match timeout(timeouts.write, stream.write(bytes)).await?? {
            0 => return Err(io::ErrorKind::WriteZero.into()),
            n => bytes = &bytes[n..],
        }
    }
    timeout(timeouts.write, stream.flush()).await?
}

async fn say_bye<T: AsyncRead + AsyncWrite + Unpin>(stream: &mut Stream<T>, why: &str) -> io::Result<()> {
    let bye = Response::Status(Status::Bye(Bye { code: None, text: text(why) }));
    let _ = timeout(Duration::from_secs(5), stream.write_all(&encode(&bye))).await;
    Ok(())
}

fn encode(r: &Response<'_>) -> Vec<u8> {
    ResponseCodec::default().encode(r).dump()
}

fn tagged(tag: Tag<'static>, body: StatusBody<'static>) -> Response<'static> {
    Response::Status(Status::Tagged(Tagged { tag, body }))
}

fn untagged(kind: StatusKind, code: Option<Code<'static>>, words: &str) -> Response<'static> {
    Response::Status(Status::Untagged(status(kind, code, words)))
}

/// A mailbox's name for a response, encoded unless UTF-8 has been enabled.
fn wire_name(name: &str, utf8: bool) -> Mailbox<'static> {
    if name.eq_ignore_ascii_case("INBOX") {
        return Mailbox::Inbox;
    }
    let shown = if utf8 { name.to_string() } else { names::encode(name) };
    Mailbox::from(AString::try_from(shown).unwrap_or_else(|_| AString::try_from("?").expect("a string")))
}

/// One item of a FETCH response, encoded, without the message's number and the brackets round
/// them all: a message's items are sent one by one, as together they may be many times its size.
fn encode_item(seq: u32, item: MessageDataItem<'static>) -> Vec<u8> {
    let mut one = encode(&Response::Data(Data::Fetch { seq: nz(seq), items: Vec1::from(item) }));
    let before = format!("* {} FETCH (", nz(seq)).len();
    one.truncate(one.len().saturating_sub(")\r\n".len()));
    one.drain(..before.min(one.len()));
    one
}

impl<S: Server> Session<'_, S> {
    /// Sends what is waiting.
    async fn send_out<T: AsyncRead + AsyncWrite + Unpin>(&mut self, stream: &mut Stream<T>, timeouts: Timeouts) -> io::Result<()> {
        send(stream, &std::mem::take(&mut self.out), timeouts).await
    }

    fn say(&mut self, r: Response<'_>) {
        self.out.extend(encode(&r));
    }

    fn data(&mut self, d: Data<'_>) {
        self.say(Response::Data(d));
    }

    fn capabilities(&self) -> Vec1<Capability<'static>> {
        let atom = |s: &str| Capability::from(Atom::try_from(s.to_string()).expect("an atom"));
        let mut all = vec![Capability::Imap4Rev1, Capability::LiteralMinus, Capability::SaslIr, Capability::Id, Capability::Enable, Capability::Idle, Capability::Namespace, Capability::Unselect, atom("CHILDREN"), atom("SPECIAL-USE"), Capability::UidPlus, Capability::Move, Capability::CondStore, Capability::QResync, Capability::Quota, Capability::QuotaRes(Resource::Storage), atom(&format!("APPENDLIMIT={}", self.config.append_limit)), Capability::Utf8(Utf8Kind::Accept)];
        if self.store.is_none() {
            if self.tls || self.config.plain_login {
                all.push(Capability::Auth(AuthMechanism::Plain));
            } else {
                all.push(Capability::LoginDisabled);
            }
            if self.starttls && !self.tls {
                all.push(Capability::StartTls);
            }
        }
        Vec1::try_from(all).expect("capabilities")
    }

    fn ok(&mut self, tag: Tag<'static>, words: &str) {
        self.say(tagged(tag, status(StatusKind::Ok, None, words)));
    }

    fn no(&mut self, tag: Tag<'static>, code: Option<Code<'static>>, words: &str) {
        self.say(tagged(tag, status(StatusKind::No, code, words)));
    }

    fn bad(&mut self, tag: Tag<'static>, words: &str) {
        self.say(tagged(tag, status(StatusKind::Bad, None, words)));
    }

    fn problem(&mut self, tag: Tag<'static>, p: Problem) {
        let (code, words) = match p {
            Problem::NoSuchMailbox => (Some(other("NONEXISTENT")), "There is no such mailbox".to_string()),
            Problem::Exists => (Some(other("ALREADYEXISTS")), "That mailbox is there already".to_string()),
            Problem::Cannot(why) => (Some(other("CANNOT")), why),
            Problem::OverQuota => (Some(Code::OverQuota), "The account is full".to_string()),
            Problem::TooBig => (Some(Code::TooBig), "Too large".to_string()),
            Problem::Unavailable => (Some(other("UNAVAILABLE")), "Try again in a moment".to_string()),
        };
        self.no(tag, code, &words);
    }

    /// Room for a literal the client wants to send, if it may: what the store holds for it, if
    /// it's large enough to ask. Or why not.
    fn make_room(&mut self, input: &mut Input, length: u32) -> Result<Option<Box<dyn Send>>, (Code<'static>, &'static str)> {
        if length <= MAX_NON_SYNC {
            return Ok(None);
        }
        let Some(store) = self.store.as_mut().filter(|_| length <= self.config.append_limit.max(MAX_COMMAND)) else { return Err((Code::TooBig, "Too large")) };
        let room = store.room(length).ok_or_else(|| (other("LIMIT"), "Too much is being sent just now: try again in a moment"))?;
        if !input.grow(length) {
            return Err((Code::TooBig, "Too large"));
        }
        Ok(Some(room))
    }

    /// A mailbox name a client gave, as a path in UTF-8.
    fn path(&self, m: &Mailbox<'_>) -> Option<String> {
        let raw = match m {
            Mailbox::Inbox => return Some("INBOX".into()),
            Mailbox::Other(o) => String::from_utf8_lossy(o.inner().as_ref()).into_owned(),
        };
        let name = if self.utf8 { raw } else { names::decode(&raw)? };
        let name = names::canonical(name.trim_end_matches(SEPARATOR));
        (!name.is_empty() && !name.split(SEPARATOR).any(str::is_empty)).then_some(name)
    }

    async fn command(&mut self, command: Command<'static>) -> Next {
        let Command { tag, body } = command;
        // A taken-back password ends its connections at their next command.
        if let Some(store) = self.store.as_mut()
            && !store.still().await
        {
            self.say(Response::Status(Status::Bye(Bye { code: None, text: text("This login no longer holds") })));
            return Next::Close;
        }
        match body {
            CommandBody::Capability => {
                self.data(Data::Capability(self.capabilities()));
                self.ok(tag, "CAPABILITY done");
            }
            CommandBody::Noop | CommandBody::Check => {
                self.refresh(true).await;
                self.ok(tag, "NOOP done");
            }
            CommandBody::Logout => {
                self.say(Response::Status(Status::Bye(Bye { code: None, text: text("Logging out") })));
                self.ok(tag, "LOGOUT done");
                return Next::Logout;
            }
            CommandBody::Id { .. } => {
                let name = (IString::try_from("name").expect("a string"), imap_codec::imap_types::core::NString::try_from("haplak-imap").expect("a string"));
                self.data(Data::Id { parameters: Some(vec![name]) });
                self.ok(tag, "ID done");
            }
            CommandBody::StartTLS if self.starttls && !self.tls && self.store.is_none() => {
                self.ok(tag, "Begin TLS now");
                return Next::StartTls;
            }
            CommandBody::StartTLS => self.bad(tag, "STARTTLS isn't offered now"),
            CommandBody::Login { username, password } if self.store.is_none() => {
                let (user, password) = (String::from_utf8_lossy(username.as_ref()).into_owned(), String::from_utf8_lossy(password.declassify().as_ref()).into_owned());
                return self.log_in(tag, &user, &password).await;
            }
            CommandBody::Authenticate { mechanism: AuthMechanism::Plain, initial_response } if self.store.is_none() => {
                if !(self.tls || self.config.plain_login) {
                    self.no(tag, Some(other("PRIVACYREQUIRED")), "Start TLS first");
                    return Next::Go;
                }
                return match initial_response {
                    Some(r) => self.plain(tag, r.declassify().clone()).await,
                    None => Next::Authenticate(tag),
                };
            }
            CommandBody::Authenticate { .. } if self.store.is_none() => self.no(tag, None, "Only PLAIN is offered"),
            CommandBody::Login { .. } | CommandBody::Authenticate { .. } => self.bad(tag, "Already logged in"),
            _ if self.store.is_none() => self.bad(tag, "Log in first"),
            CommandBody::Enable { capabilities } => {
                let mut enabled = Vec::new();
                for c in capabilities.into_iter() {
                    let name = c.to_string().to_ascii_uppercase();
                    match name.as_str() {
                        "CONDSTORE" => self.condstore = true,
                        "QRESYNC" => (self.condstore, self.qresync) = (true, true),
                        "UTF8=ACCEPT" => self.utf8 = true,
                        _ => continue,
                    }
                    enabled.push(c);
                }
                self.data(Data::Enabled { capabilities: enabled });
                self.ok(tag, "ENABLE done");
            }
            CommandBody::Namespace => {
                let personal = vec![Namespace { prefix: IString::try_from("").expect("a string"), delimiter: QuotedChar::try_from(SEPARATOR).ok(), extensions: Vec::new() }];
                self.data(Data::Namespace { personal, other: Vec::new(), shared: Vec::new() });
                self.ok(tag, "NAMESPACE done");
            }
            CommandBody::Select { mailbox, parameters } => return self.select(tag, &mailbox, parameters, false).await,
            CommandBody::Examine { mailbox, parameters } => return self.select(tag, &mailbox, parameters, true).await,
            CommandBody::Create { mailbox } => match self.path(&mailbox) {
                Some(name) => match self.store().create(&name).await {
                    Ok(()) => self.ok(tag, "CREATE done"),
                    Err(p) => self.problem(tag, p),
                },
                None => self.no(tag, Some(other("CANNOT")), "That isn't a mailbox name"),
            },
            CommandBody::Delete { mailbox } => match self.path(&mailbox) {
                Some(name) => {
                    let result = self.store().delete(&name).await;
                    match result {
                        Ok(()) => self.ok(tag, "DELETE done"),
                        Err(p) => self.problem(tag, p),
                    }
                }
                None => self.problem(tag, Problem::NoSuchMailbox),
            },
            CommandBody::Rename { from, to } => match (self.path(&from), self.path(&to)) {
                (Some(from), Some(to)) => match self.store().rename(&from, &to).await {
                    Ok(()) => self.ok(tag, "RENAME done"),
                    Err(p) => self.problem(tag, p),
                },
                _ => self.no(tag, Some(other("CANNOT")), "That isn't a mailbox name"),
            },
            // Every mailbox is subscribed.
            CommandBody::Subscribe { .. } | CommandBody::Unsubscribe { .. } => self.ok(tag, "Done"),
            CommandBody::List { reference, mailbox_wildcard } => self.list(tag, &reference, &mailbox_wildcard, false).await,
            CommandBody::Lsub { reference, mailbox_wildcard } => self.list(tag, &reference, &mailbox_wildcard, true).await,
            CommandBody::Status { mailbox, item_names } => self.status(tag, &mailbox, &item_names).await,
            CommandBody::Append { mailbox, flags, date, message } => {
                let bytes = match message {
                    LiteralOrLiteral8::Literal(l) => l.into_inner().into_owned(),
                    LiteralOrLiteral8::Literal8(l) => l.data.into_owned(),
                };
                let Some(name) = self.path(&mailbox) else { return self.no_mailbox(tag) };
                if bytes.len() > self.config.append_limit as usize {
                    self.problem(tag, Problem::TooBig);
                    return Next::Go;
                }
                let date = date.map(|d| d.as_ref().timestamp());
                match self.store().append(&name, Flags::of(&flags), date, bytes).await {
                    Ok((uid_validity, uid)) => {
                        self.refresh(true).await;
                        self.say(tagged(tag, status(StatusKind::Ok, Some(Code::AppendUid { uid_validity: nz(uid_validity), uid: nz(uid) }), "APPEND done")));
                    }
                    Err(Problem::NoSuchMailbox) => self.no(tag, Some(Code::TryCreate), "There is no such mailbox"),
                    Err(p) => self.problem(tag, p),
                }
            }
            CommandBody::GetQuotaRoot { mailbox } => {
                self.data(Data::QuotaRoot { mailbox, roots: vec![AString::try_from("").expect("a string")] });
                self.quota(tag).await;
            }
            CommandBody::GetQuota { .. } => self.quota(tag).await,
            CommandBody::SetQuota { .. } => self.no(tag, None, "Quotas are set by an admin"),
            _ if self.selected.is_none() => self.bad(tag, "Select a mailbox first"),
            CommandBody::Unselect => {
                self.selected = None;
                self.ok(tag, "UNSELECT done");
            }
            CommandBody::Close => {
                // Deleted messages go, without saying so.
                if let Some(s) = self.selected.as_ref().filter(|s| !s.read_only) {
                    let (id, uids) = (s.info.id, s.messages().iter().filter(|m| m.flags.deleted).map(|m| m.uid).collect::<Vec<_>>());
                    if !uids.is_empty() {
                        let _ = self.store().expunge(id, uids).await;
                    }
                }
                self.selected = None;
                self.ok(tag, "CLOSE done");
            }
            CommandBody::Expunge => self.expunge(tag, None).await,
            CommandBody::ExpungeUid { sequence_set } => self.expunge(tag, Some(sequence_set)).await,
            CommandBody::Search { criteria, uid, .. } => self.search(tag, criteria.into_iter().collect(), uid).await,
            CommandBody::Fetch { sequence_set, macro_or_item_names, uid, modifiers } => return Next::Fetch(Box::new(Fetch { tag, set: sequence_set, names: macro_or_item_names, uid, modifiers })),
            CommandBody::Store { sequence_set, kind, response, flags, uid, modifiers } => self.store_flags(tag, &sequence_set, kind, response, &flags, uid, modifiers).await,
            CommandBody::Copy { sequence_set, mailbox, uid } => self.copy(tag, &sequence_set, &mailbox, uid, false).await,
            CommandBody::Move { sequence_set, mailbox, uid } => self.copy(tag, &sequence_set, &mailbox, uid, true).await,
            CommandBody::Idle => {
                self.refresh(true).await;
                return Next::Idle(tag);
            }
            _ => self.bad(tag, "That command isn't offered"),
        }
        Next::Go
    }

    fn store(&mut self) -> &mut S::Store {
        self.store.as_mut().expect("logged in")
    }

    fn no_mailbox(&mut self, tag: Tag<'static>) -> Next {
        self.problem(tag, Problem::NoSuchMailbox);
        Next::Go
    }

    async fn log_in(&mut self, tag: Tag<'static>, user: &str, password: &str) -> Next {
        if !(self.tls || self.config.plain_login) {
            self.no(tag, Some(other("PRIVACYREQUIRED")), "Start TLS first");
            return Next::Go;
        }
        match self.server.login(self.client, user, password).await {
            Ok(store) => {
                self.store = Some(store);
                self.say(tagged(tag, status(StatusKind::Ok, Some(Code::Capability(self.capabilities())), "Logged in")));
                Next::Go
            }
            Err(refused) => {
                self.failures += 1;
                let (code, words) = match refused {
                    Refused::Wrong => ("AUTHENTICATIONFAILED", "The address or app password is wrong"),
                    Refused::LockedOut => ("AUTHENTICATIONFAILED", "Too many wrong passwords: try again later"),
                    Refused::Unavailable => ("UNAVAILABLE", "Try again in a moment"),
                };
                self.no(tag, Some(other(code)), words);
                if self.failures >= MAX_FAILURES || refused == Refused::LockedOut {
                    self.say(Response::Status(Status::Bye(Bye { code: None, text: text("Too many wrong passwords") })));
                    return Next::Close;
                }
                Next::Go
            }
        }
    }

    /// SASL PLAIN: `authzid NUL authcid NUL password`.
    async fn plain(&mut self, tag: Tag<'static>, bytes: std::borrow::Cow<'_, [u8]>) -> Next {
        let parts: Vec<&[u8]> = bytes.split(|b| *b == 0).collect();
        let [authz, user, password] = parts.as_slice() else {
            self.bad(tag, "That isn't SASL PLAIN");
            return Next::Go;
        };
        let (user, password) = (String::from_utf8_lossy(user).into_owned(), String::from_utf8_lossy(password).into_owned());
        if !authz.is_empty() && !authz.eq_ignore_ascii_case(user.as_bytes()) {
            self.no(tag, Some(other("AUTHORIZATIONFAILED")), "Logging in as another isn't allowed");
            return Next::Go;
        }
        self.log_in(tag, &user, &password).await
    }

    /// Tells the client what has changed in the selected mailbox. Gone messages only if
    /// `may_expunge`.
    async fn refresh(&mut self, may_expunge: bool) {
        let Some(s) = self.selected.as_ref() else { return };
        let (id, since) = (s.info.id, s.modseq);
        let Ok((info, changes)) = self.store().changes(id, since).await else { return };
        let (vanished, condstore) = (self.qresync, self.condstore);
        let Some(s) = self.selected.as_mut() else { return };
        let highest = info.highest_modseq;
        s.info = info;
        let told = s.absorb(changes, highest, may_expunge, vanished, condstore);
        self.tell(told, false);
    }

    /// Says what has happened; with `uid`, FETCH responses carry UIDs.
    fn tell(&mut self, told: Vec<Told>, uid: bool) {
        for t in told {
            match t {
                Told::Expunge(seq) => self.data(Data::Expunge(nz(seq))),
                Told::Vanished(uids) => {
                    if let Some(known_uids) = uid_set(&uids) {
                        self.data(Data::Vanished { earlier: false, known_uids });
                    }
                }
                Told::Exists(n) => self.data(Data::Exists(n)),
                Told::Flags(seq) => {
                    let Some(meta) = self.selected.as_ref().and_then(|s| s.at(seq)).cloned() else { continue };
                    let mut items = vec![MessageDataItem::Flags(meta.flags.imap())];
                    if uid || self.qresync {
                        items.push(MessageDataItem::Uid(nz(meta.uid)));
                    }
                    if self.condstore {
                        items.push(MessageDataItem::ModSeq(NonZeroU64::new(meta.modseq).unwrap_or(NonZeroU64::MIN)));
                    }
                    self.data(Data::Fetch { seq: nz(seq), items: Vec1::try_from(items).expect("items") });
                }
            }
        }
    }

    async fn select(&mut self, tag: Tag<'static>, mailbox: &Mailbox<'_>, parameters: Vec<SelectParameter>, read_only: bool) -> Next {
        if self.selected.take().is_some() && self.qresync {
            self.say(untagged(StatusKind::Ok, Some(Code::Closed), "Previous mailbox closed"));
        }
        let Some(name) = self.path(mailbox) else { return self.no_mailbox(tag) };
        let (info, messages) = match self.store().open(&name).await {
            Ok(opened) => opened,
            Err(p) => {
                self.problem(tag, p);
                return Next::Go;
            }
        };
        let mut resync = None;
        for p in parameters {
            match p {
                SelectParameter::CondStore => self.condstore = true,
                SelectParameter::QResync { uid_validity, mod_sequence_value, .. } if self.qresync => resync = Some((uid_validity.get(), mod_sequence_value.get())),
                SelectParameter::QResync { .. } => {
                    self.bad(tag, "Enable QRESYNC first");
                    return Next::Go;
                }
            }
        }
        let s = Selected::new(info, messages, read_only);
        let system = [Flag::Answered, Flag::Flagged, Flag::Deleted, Flag::Seen, Flag::Draft];
        self.data(Data::Flags(system.to_vec()));
        let mut permanent: Vec<FlagPerm> = if read_only { Vec::new() } else { system.into_iter().map(FlagPerm::Flag).collect() };
        if !read_only {
            permanent.push(FlagPerm::Asterisk);
        }
        self.say(untagged(StatusKind::Ok, Some(Code::PermanentFlags(permanent)), "Flags kept"));
        self.data(Data::Exists(s.len()));
        self.data(Data::Recent(0));
        self.say(untagged(StatusKind::Ok, Some(Code::UidValidity(nz(s.info.id))), "UIDs valid"));
        self.say(untagged(StatusKind::Ok, Some(Code::UidNext(nz(s.info.uid_next.max(s.last_uid() + 1)))), "Next UID"));
        if let Some(first) = s.messages().iter().position(|m| !m.flags.seen) {
            self.say(untagged(StatusKind::Ok, Some(Code::Unseen(nz(first as u32 + 1))), "First unseen"));
        }
        self.say(untagged(StatusKind::Ok, Some(Code::HighestModSeq(NonZeroU64::new(s.modseq).unwrap_or(NonZeroU64::MIN))), "Highest modseq"));
        let id = s.info.id;
        self.selected = Some(s);
        // QRESYNC: what has happened since the client was last here.
        if let Some((validity, since)) = resync
            && validity == id
            && let Ok((_, changes)) = self.store().changes(id, since).await
        {
            if let Some(known_uids) = uid_set(&changes.gone) {
                self.data(Data::Vanished { earlier: true, known_uids });
            }
            let changed: Vec<u32> = changes.changed.iter().map(|m| m.uid).collect();
            let seqs: Vec<u32> = changed.iter().filter_map(|uid| self.selected.as_ref()?.seq_of(*uid)).collect();
            self.tell(seqs.into_iter().map(Told::Flags).collect(), true);
        }
        let code = if read_only { Code::ReadOnly } else { Code::ReadWrite };
        self.say(tagged(tag, status(StatusKind::Ok, Some(code), "Selected")));
        Next::Go
    }

    async fn list(&mut self, tag: Tag<'static>, reference: &Mailbox<'_>, pattern: &ListMailbox<'_>, lsub: bool) {
        let pattern = match pattern {
            ListMailbox::Token(t) => String::from_utf8_lossy(t.as_ref()).into_owned(),
            ListMailbox::String(s) => String::from_utf8_lossy(s.as_ref()).into_owned(),
        };
        let reference = match reference {
            Mailbox::Inbox => "INBOX".to_string(),
            Mailbox::Other(o) => String::from_utf8_lossy(o.inner().as_ref()).into_owned(),
        };
        let delimiter = QuotedChar::try_from(SEPARATOR).ok();
        // An empty pattern asks for the separator.
        if pattern.is_empty() {
            let d = Data::List { items: vec![FlagNameAttribute::Noselect], delimiter, mailbox: Mailbox::from(AString::try_from("").expect("a string")) };
            self.data(d);
            return self.ok(tag, "LIST done");
        }
        let decode = |s: &str| if self.utf8 { Some(s.to_string()) } else { names::decode(s) };
        let (Some(reference), Some(pattern)) = (decode(&reference), decode(&pattern)) else { return self.ok(tag, "LIST done") };
        let pattern = format!("{reference}{pattern}");
        if pattern.len() > MAX_PATTERN {
            return self.bad(tag, "That pattern is too long");
        }
        let all = match self.store().mailboxes().await {
            Ok(all) => all,
            Err(p) => return self.problem(tag, p),
        };
        for m in &all {
            // Long patterns and many mailboxes add up: other connections have their turns.
            tokio::task::consume_budget().await;
            if !names::matches(&pattern, &m.name) {
                continue;
            }
            let prefix = format!("{}{SEPARATOR}", m.name);
            let children = all.iter().any(|o| o.name.starts_with(&prefix));
            let mut items: Vec<FlagNameAttribute> = m.special.and_then(|s| s.attribute()).into_iter().collect();
            let child = if children { "HasChildren" } else { "HasNoChildren" };
            items.push(FlagNameAttribute::from(Atom::try_from(child).expect("an atom")));
            let mailbox = wire_name(&m.name, self.utf8);
            self.data(if lsub { Data::Lsub { items, delimiter, mailbox } } else { Data::List { items, delimiter, mailbox } });
        }
        self.ok(tag, if lsub { "LSUB done" } else { "LIST done" });
    }

    async fn status(&mut self, tag: Tag<'static>, mailbox: &Mailbox<'_>, names: &[StatusDataItemName]) {
        let Some(name) = self.path(mailbox) else { return self.problem(tag, Problem::NoSuchMailbox) };
        let all = match self.store().mailboxes().await {
            Ok(all) => all,
            Err(p) => return self.problem(tag, p),
        };
        let Some(m) = all.into_iter().find(|m| m.name == name) else { return self.problem(tag, Problem::NoSuchMailbox) };
        let items: Vec<StatusDataItem> = names
            .iter()
            .filter_map(|n| match n {
                StatusDataItemName::Messages => Some(StatusDataItem::Messages(m.total)),
                StatusDataItemName::Recent => Some(StatusDataItem::Recent(0)),
                StatusDataItemName::UidNext => Some(StatusDataItem::UidNext(nz(m.uid_next))),
                StatusDataItemName::UidValidity => Some(StatusDataItem::UidValidity(nz(m.id))),
                StatusDataItemName::Unseen => Some(StatusDataItem::Unseen(m.unseen)),
                StatusDataItemName::HighestModSeq => Some(StatusDataItem::HighestModSeq(m.highest_modseq)),
                _ => None,
            })
            .collect();
        self.data(Data::Status { mailbox: wire_name(&m.name, self.utf8), items: items.into() });
        self.ok(tag, "STATUS done");
    }

    async fn quota(&mut self, tag: Tag<'static>) {
        match self.store().quota().await {
            Ok(q) => {
                if let Some(limit) = q.limit {
                    let quotas = Vec1::from(QuotaGet::new(Resource::Storage, q.used / 1024, limit / 1024));
                    self.data(Data::Quota { root: AString::try_from("").expect("a string"), quotas });
                }
                self.ok(tag, "QUOTA done");
            }
            Err(p) => self.problem(tag, p),
        }
    }

    fn resolve(&mut self, tag: &Tag<'static>, set: &SequenceSet, uid: bool) -> Option<Vec<u32>> {
        match self.selected.as_ref().expect("selected").resolve(set, uid) {
            Ok(seqs) => Some(seqs),
            Err(NoSuchMessage) => {
                self.bad(tag.clone(), "There is no such message");
                None
            }
        }
    }

    async fn expunge(&mut self, tag: Tag<'static>, only: Option<SequenceSet>) {
        let s = self.selected.as_ref().expect("selected");
        if s.read_only {
            return self.no(tag, Some(other("CANNOT")), "The mailbox is read-only");
        }
        let id = s.info.id;
        let within = match &only {
            Some(set) => match self.resolve(&tag, set, true) {
                Some(seqs) => Some(seqs),
                None => return,
            },
            None => None,
        };
        let s = self.selected.as_ref().expect("selected");
        let uids: Vec<u32> = s.messages().iter().enumerate().filter(|(i, m)| m.flags.deleted && within.as_ref().is_none_or(|w| w.contains(&(*i as u32 + 1)))).map(|(_, m)| m.uid).collect();
        if !uids.is_empty() {
            match self.store().expunge(id, uids).await {
                Ok(gone) => {
                    let vanished = self.qresync;
                    let told = self.selected.as_mut().expect("selected").remove(&gone, vanished);
                    self.tell(told, false);
                }
                Err(p) => return self.problem(tag, p),
            }
        }
        self.refresh(true).await;
        self.ok(tag, "EXPUNGE done");
    }

    async fn search(&mut self, tag: Tag<'static>, keys: Vec<SearchKey<'static>>, uid: bool) {
        let s = self.selected.as_ref().expect("selected");
        let (id, count, last_uid) = (s.info.id, s.len(), s.last_uid());
        let metas: Vec<Meta> = s.messages().to_vec();
        let need = needs_message(&keys);
        let mut found = Vec::new();
        let mut highest = 0;
        for (i, meta) in metas.iter().enumerate() {
            let raw = if need {
                match self.store().message(id, meta.uid).await {
                    Ok(Some(raw)) => Some(raw),
                    Ok(None) => continue,
                    Err(p) => return self.problem(tag, p),
                }
            } else {
                None
            };
            let c = Candidate { seq: i as u32 + 1, meta, raw: raw.as_deref(), count, last_uid };
            if matches_all(&keys, &c) {
                found.push(nz(if uid { meta.uid } else { i as u32 + 1 }));
                highest = highest.max(meta.modseq);
            }
        }
        let modseq = keys.iter().any(|k| matches!(k, SearchKey::ModSequence { .. })).then(|| NonZeroU64::new(highest)).flatten();
        if modseq.is_some() {
            self.condstore = true;
        }
        self.data(Data::Search(found, modseq));
        self.refresh(false).await;
        self.ok(tag, "SEARCH done");
    }

    /// Sends what is asked of each message, with no more than one message, and one item of it, in
    /// memory at a time.
    async fn fetch<T: AsyncRead + AsyncWrite + Unpin>(&mut self, fetch: Fetch, stream: &mut Stream<T>, timeouts: Timeouts) -> io::Result<()> {
        let Fetch { tag, set, names, uid, modifiers } = fetch;
        let mut names = match names {
            MacroOrMessageDataItemNames::Macro(m) => m.expand().into_iter().map(|n| n.into_static()).collect(),
            MacroOrMessageDataItemNames::MessageDataItemNames(n) => n,
        };
        let mut changed_since = None;
        for m in modifiers {
            match m {
                FetchModifier::ChangedSince(n) => changed_since = Some(n.get()),
                FetchModifier::Vanished if !(self.qresync && uid) => {
                    self.bad(tag, "VANISHED needs QRESYNC and UID FETCH");
                    return Ok(());
                }
                FetchModifier::Vanished => {}
            }
        }
        if changed_since.is_some() || names.contains(&MessageDataItemName::ModSeq) {
            self.condstore = true;
        }
        if uid && !names.contains(&MessageDataItemName::Uid) {
            names.push(MessageDataItemName::Uid);
        }
        if changed_since.is_some() && !names.contains(&MessageDataItemName::ModSeq) {
            names.push(MessageDataItemName::ModSeq);
        }
        let Some(seqs) = self.resolve(&tag, &set, uid) else { return Ok(()) };
        let s = self.selected.as_ref().expect("selected");
        let (id, read_only) = (s.info.id, s.read_only);
        let mut wanted: Vec<(u32, Meta)> = seqs.into_iter().filter_map(|seq| s.at(seq).map(|m| (seq, m.clone()))).filter(|(_, m)| changed_since.is_none_or(|c| m.modseq > c)).collect();
        // Reading a body marks the message seen.
        let reads = names.iter().any(|n| matches!(n, MessageDataItemName::BodyExt { peek: false, .. } | MessageDataItemName::Rfc822 | MessageDataItemName::Rfc822Text));
        if reads && !read_only {
            let unseen: Vec<(u32, Flags)> = wanted.iter().filter(|(_, m)| !m.flags.seen && !self.selected.as_ref().is_some_and(|s| s.is_gone(m.uid))).map(|(_, m)| (m.uid, Flags { seen: true, ..m.flags.clone() })).collect();
            if !unseen.is_empty()
                && let Ok(stored) = self.store().store(id, unseen, None).await
            {
                for meta in stored.changed {
                    if let Some(w) = wanted.iter_mut().find(|(_, m)| m.uid == meta.uid) {
                        w.1 = meta.clone();
                    }
                    self.selected.as_mut().expect("selected").update(meta);
                }
                if !names.contains(&MessageDataItemName::Flags) {
                    names.push(MessageDataItemName::Flags);
                }
            }
        }
        // Each is answered once, however often it's asked for (peeking or not, it's the same).
        for n in &mut names {
            if let MessageDataItemName::BodyExt { peek, .. } = n {
                *peek = true;
            }
        }
        let mut asked = HashSet::new();
        names.retain(|n| asked.insert(n.clone()));
        let needs_raw = names.iter().any(|n| !matches!(n, MessageDataItemName::Flags | MessageDataItemName::Uid | MessageDataItemName::Rfc822Size | MessageDataItemName::InternalDate | MessageDataItemName::ModSeq));
        for (seq, meta) in wanted {
            let raw = if needs_raw {
                match self.store().message(id, meta.uid).await {
                    Ok(Some(raw)) => raw,
                    // Gone since: there's nothing to say of it.
                    Ok(None) => continue,
                    Err(p) => {
                        self.problem(tag, p);
                        return Ok(());
                    }
                }
            } else {
                Vec::new()
            };
            let mut any = false;
            for item in names.iter().filter_map(|n| item(n, &meta, &raw)) {
                self.out.extend(if any { b" ".to_vec() } else { format!("* {} FETCH (", nz(seq)).into_bytes() });
                self.out.extend(encode_item(seq, item));
                any = true;
                if self.out.len() >= SEND_AT {
                    self.send_out(stream, timeouts).await?;
                }
            }
            if any {
                self.out.extend(b")\r\n");
            }
        }
        self.refresh(false).await;
        self.ok(tag, "FETCH done");
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn store_flags(&mut self, tag: Tag<'static>, set: &SequenceSet, kind: StoreType, response: StoreResponse, flags: &[Flag<'_>], uid: bool, modifiers: Vec<StoreModifier>) {
        let s = self.selected.as_ref().expect("selected");
        if s.read_only {
            return self.no(tag, Some(other("CANNOT")), "The mailbox is read-only");
        }
        let id = s.info.id;
        let unchanged_since = modifiers.into_iter().map(|StoreModifier::UnchangedSince(n)| n).next();
        if unchanged_since.is_some() {
            self.condstore = true;
        }
        let Some(seqs) = self.resolve(&tag, set, uid) else { return };
        let op = match kind {
            StoreType::Replace => Op::Replace,
            StoreType::Add => Op::Add,
            StoreType::Remove => Op::Remove,
        };
        let s = self.selected.as_ref().expect("selected");
        let mut asked: Vec<(u32, Flags)> = Vec::new();
        let mut modified: Vec<u32> = Vec::new();
        let mut same: Vec<u32> = Vec::new();
        for seq in &seqs {
            let Some(m) = s.at(*seq) else { continue };
            if unchanged_since.is_some_and(|u| m.modseq > u) {
                modified.push(if uid { m.uid } else { *seq });
                continue;
            }
            let next = apply(&m.flags, op, flags);
            if next == m.flags { same.push(*seq) } else { asked.push((m.uid, next)) }
        }
        let stored = if asked.is_empty() {
            Stored::default()
        } else {
            match self.store().store(id, asked, unchanged_since).await {
                Ok(stored) => stored,
                Err(p) => return self.problem(tag, p),
            }
        };
        let mut told = Vec::new();
        for meta in stored.changed {
            let s = self.selected.as_mut().expect("selected");
            if let Some(seq) = s.seq_of(meta.uid) {
                told.push(seq);
            }
            s.update(meta);
        }
        for u in stored.modified {
            let s = self.selected.as_ref().expect("selected");
            if let Some(seq) = s.seq_of(u) {
                modified.push(if uid { u } else { seq });
            }
        }
        // Unchanged messages are told too, unless silent, as their flags were asked about.
        if response == StoreResponse::Answer {
            told.extend(same);
            told.sort_unstable();
            self.tell(told.into_iter().map(Told::Flags).collect(), uid);
        } else if self.condstore {
            for seq in told {
                let Some(meta) = self.selected.as_ref().and_then(|s| s.at(seq)).cloned() else { continue };
                let mut items = vec![MessageDataItem::ModSeq(NonZeroU64::new(meta.modseq).unwrap_or(NonZeroU64::MIN))];
                if uid {
                    items.push(MessageDataItem::Uid(nz(meta.uid)));
                }
                self.data(Data::Fetch { seq: nz(seq), items: Vec1::try_from(items).expect("items") });
            }
        }
        self.refresh(false).await;
        match uid_set(&modified) {
            Some(set) => self.say(tagged(tag, status(StatusKind::Ok, Some(Code::Modified(set)), "Some had changed"))),
            None => self.ok(tag, "STORE done"),
        }
    }

    async fn copy(&mut self, tag: Tag<'static>, set: &SequenceSet, mailbox: &Mailbox<'_>, uid: bool, remove: bool) {
        let Some(to) = self.path(mailbox) else { return self.problem(tag, Problem::NoSuchMailbox) };
        let Some(seqs) = self.resolve(&tag, set, uid) else { return };
        let s = self.selected.as_ref().expect("selected");
        if remove && s.read_only {
            return self.no(tag, Some(other("CANNOT")), "The mailbox is read-only");
        }
        let id = s.info.id;
        let uids: Vec<u32> = seqs.iter().filter_map(|seq| s.at(*seq)).filter(|m| !s.is_gone(m.uid)).map(|m| m.uid).collect();
        if uids.is_empty() {
            return self.ok(tag, if remove { "MOVE done" } else { "COPY done" });
        }
        match self.store().copy(id, uids, &to, remove).await {
            Ok(copied) => {
                let (from, there): (Vec<u32>, Vec<u32>) = copied.pairs.iter().copied().unzip();
                let code = match (uidplus_set(&from), uidplus_set(&there)) {
                    (Some(source), Some(destination)) => Some(Code::CopyUid { uid_validity: nz(copied.uid_validity), source, destination }),
                    _ => None,
                };
                if remove {
                    self.say(untagged(StatusKind::Ok, code, "Moved"));
                    let vanished = self.qresync;
                    let told = self.selected.as_mut().expect("selected").remove(&from, vanished);
                    self.tell(told, false);
                    self.refresh(true).await;
                    self.ok(tag, "MOVE done");
                } else {
                    self.refresh(true).await;
                    self.say(tagged(tag, status(StatusKind::Ok, code, "COPY done")));
                }
            }
            Err(Problem::NoSuchMailbox) => self.no(tag, Some(Code::TryCreate), "There is no such mailbox"),
            Err(p) => self.problem(tag, p),
        }
    }
}

/// One item of a FETCH response, for a message whose bytes are `raw`.
fn item(name: &MessageDataItemName<'_>, meta: &Meta, raw: &[u8]) -> Option<MessageDataItem<'static>> {
    Some(match name {
        MessageDataItemName::Body => MessageDataItem::Body(mime::body_structure(raw, false)),
        MessageDataItemName::BodyStructure => MessageDataItem::BodyStructure(mime::body_structure(raw, true)),
        MessageDataItemName::BodyExt { section, partial, .. } => {
            let bytes = mime::partial(&mime::section(raw, section.as_ref()), *partial);
            MessageDataItem::BodyExt { section: section.clone().map(|s| s.into_static()), origin: partial.map(|p| p.0), data: mime::data(&bytes) }
        }
        MessageDataItemName::Envelope => MessageDataItem::Envelope(mime::envelope(raw)),
        MessageDataItemName::Flags => MessageDataItem::Flags(meta.flags.imap()),
        MessageDataItemName::InternalDate => MessageDataItem::InternalDate(date_time(meta.internal_date)),
        MessageDataItemName::Rfc822 => MessageDataItem::Rfc822(mime::data(raw)),
        MessageDataItemName::Rfc822Header => MessageDataItem::Rfc822Header(mime::data(&mime::section(raw, Some(&imap_codec::imap_types::fetch::Section::Header(None))))),
        MessageDataItemName::Rfc822Text => MessageDataItem::Rfc822Text(mime::data(&mime::section(raw, Some(&imap_codec::imap_types::fetch::Section::Text(None))))),
        MessageDataItemName::Rfc822Size => MessageDataItem::Rfc822Size(meta.size),
        MessageDataItemName::Uid => MessageDataItem::Uid(nz(meta.uid)),
        MessageDataItemName::ModSeq => MessageDataItem::ModSeq(NonZeroU64::new(meta.modseq).unwrap_or(NonZeroU64::MIN)),
        // BINARY isn't offered.
        MessageDataItemName::Binary { .. } | MessageDataItemName::BinarySize { .. } => return None,
    })
}
