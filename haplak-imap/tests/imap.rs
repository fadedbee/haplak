//! The server against an account kept in memory, driven by a client that writes IMAP by hand.

use haplak_imap::pure::types::{Changes, Flags, MailboxInfo, Meta, Special};
use haplak_imap::{Config, Copied, Problem, Quota, Refused, Server, Store, Stored, Timeouts, Tls, serve};
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Semaphore, watch};
use tokio_rustls::rustls::pki_types::ServerName;
use tokio_rustls::rustls::{ClientConfig, RootCertStore, ServerConfig};

struct Mbox {
    id: u32,
    name: String,
    special: Option<Special>,
    uid_next: u32,
    messages: Vec<(Meta, Vec<u8>)>,
    /// When each UID left.
    gone: Vec<(u64, u32)>,
    made: u64,
}

impl Mbox {
    fn info(&self) -> MailboxInfo {
        let highest = self.messages.iter().map(|(m, _)| m.modseq).chain(self.gone.iter().map(|g| g.0)).max().unwrap_or(0).max(self.made);
        MailboxInfo { id: self.id, name: self.name.clone(), special: self.special, uid_next: self.uid_next, total: self.messages.len() as u32, unseen: self.messages.iter().filter(|(m, _)| !m.flags.seen).count() as u32, highest_modseq: highest }
    }
}

struct Account {
    boxes: Vec<Mbox>,
    modseq: u64,
    next_id: u32,
}

impl Account {
    fn new() -> Account {
        let mut a = Account { boxes: Vec::new(), modseq: 1, next_id: 100 };
        for (name, special) in [("INBOX", Some(Special::Inbox)), ("Sent", Some(Special::Sent)), ("Archive", Some(Special::Archive)), ("Trash", Some(Special::Trash))] {
            a.make(name, special);
        }
        a
    }

    fn make(&mut self, name: &str, special: Option<Special>) {
        self.next_id += 1;
        self.modseq += 1;
        self.boxes.push(Mbox { id: self.next_id, name: name.into(), special, uid_next: 1, messages: Vec::new(), gone: Vec::new(), made: self.modseq });
    }

    fn named(&mut self, name: &str) -> Result<&mut Mbox, Problem> {
        self.boxes.iter_mut().find(|b| b.name == name).ok_or(Problem::NoSuchMailbox)
    }

    fn by_id(&mut self, id: u32) -> Result<&mut Mbox, Problem> {
        self.boxes.iter_mut().find(|b| b.id == id).ok_or(Problem::NoSuchMailbox)
    }

    fn tick(&mut self) -> u64 {
        self.modseq += 1;
        self.modseq
    }

    fn add(&mut self, to: &str, flags: Flags, date: i64, bytes: Vec<u8>) -> Result<(u32, u32), Problem> {
        let modseq = self.tick();
        let b = self.named(to)?;
        let uid = b.uid_next;
        b.uid_next += 1;
        b.messages.push((Meta { uid, flags, modseq, size: bytes.len() as u32, internal_date: date }, bytes));
        Ok((b.id, uid))
    }
}

#[derive(Clone)]
struct Shared {
    account: Arc<Mutex<Account>>,
    changes: Arc<watch::Sender<u64>>,
    revoked: Arc<AtomicBool>,
    /// How many messages' bytes have been asked for.
    served: Arc<AtomicUsize>,
    /// Bytes of literals that may be on their way at once.
    room: Arc<Semaphore>,
}

impl Shared {
    fn new() -> Shared {
        Shared { account: Arc::new(Mutex::new(Account::new())), changes: Arc::new(watch::channel(0).0), revoked: Arc::new(AtomicBool::new(false)), served: Arc::new(AtomicUsize::new(0)), room: Arc::new(Semaphore::new(200_000)) }
    }

    fn changed(&self) {
        self.changes.send_modify(|n| *n += 1);
    }
}

struct Users(Shared);

impl Server for Users {
    type Store = Mail;

    async fn login(&self, _client: IpAddr, username: &str, password: &str) -> Result<Mail, Refused> {
        if username != "ann@b.test" || password != "secret" {
            return Err(Refused::Wrong);
        }
        Ok(Mail { shared: self.0.clone(), seen: self.0.changes.subscribe() })
    }
}

struct Mail {
    shared: Shared,
    seen: watch::Receiver<u64>,
}

impl Mail {
    fn change<T>(&self, f: impl FnOnce(&mut Account) -> Result<T, Problem>) -> Result<T, Problem> {
        let result = f(&mut self.shared.account.lock().unwrap());
        if result.is_ok() {
            self.shared.changed();
        }
        result
    }

    fn look<T>(&self, f: impl FnOnce(&mut Account) -> Result<T, Problem>) -> Result<T, Problem> {
        f(&mut self.shared.account.lock().unwrap())
    }
}

impl Store for Mail {
    async fn mailboxes(&mut self) -> Result<Vec<MailboxInfo>, Problem> {
        self.look(|a| Ok(a.boxes.iter().map(Mbox::info).collect()))
    }

    async fn create(&mut self, name: &str) -> Result<(), Problem> {
        self.change(|a| {
            if a.named(name).is_ok() {
                return Err(Problem::Exists);
            }
            a.make(name, None);
            Ok(())
        })
    }

    async fn delete(&mut self, name: &str) -> Result<(), Problem> {
        if name == "INBOX" {
            return Err(Problem::Cannot("The inbox can't be deleted".into()));
        }
        self.change(|a| {
            a.named(name)?;
            a.boxes.retain(|b| b.name != name);
            Ok(())
        })
    }

    async fn rename(&mut self, from: &str, to: &str) -> Result<(), Problem> {
        self.change(|a| {
            if a.named(to).is_ok() {
                return Err(Problem::Exists);
            }
            a.named(from)?.name = to.into();
            Ok(())
        })
    }

    async fn open(&mut self, name: &str) -> Result<(MailboxInfo, Vec<Meta>), Problem> {
        self.look(|a| {
            let b = a.named(name)?;
            Ok((b.info(), b.messages.iter().map(|(m, _)| m.clone()).collect()))
        })
    }

    async fn changes(&mut self, mailbox: u32, since: u64) -> Result<(MailboxInfo, Changes), Problem> {
        self.look(|a| {
            let b = a.by_id(mailbox)?;
            let changed = b.messages.iter().filter(|(m, _)| m.modseq > since).map(|(m, _)| m.clone()).collect();
            let gone = b.gone.iter().filter(|g| g.0 > since).map(|g| g.1).collect();
            Ok((b.info(), Changes { changed, gone }))
        })
    }

    async fn message(&mut self, mailbox: u32, uid: u32) -> Result<Option<Vec<u8>>, Problem> {
        self.shared.served.fetch_add(1, Ordering::SeqCst);
        self.look(|a| Ok(a.by_id(mailbox)?.messages.iter().find(|(m, _)| m.uid == uid).map(|(_, b)| b.clone())))
    }

    async fn store(&mut self, mailbox: u32, flags: Vec<(u32, Flags)>, unchanged_since: Option<u64>) -> Result<Stored, Problem> {
        self.change(|a| {
            let modseq = a.tick();
            let b = a.by_id(mailbox)?;
            let mut stored = Stored::default();
            for (uid, f) in flags {
                let Some((m, _)) = b.messages.iter_mut().find(|(m, _)| m.uid == uid) else { continue };
                if unchanged_since.is_some_and(|u| m.modseq > u) {
                    stored.modified.push(uid);
                    continue;
                }
                m.flags = f;
                m.modseq = modseq;
                stored.changed.push(m.clone());
            }
            Ok(stored)
        })
    }

    async fn copy(&mut self, mailbox: u32, uids: Vec<u32>, to: &str, remove: bool) -> Result<Copied, Problem> {
        self.change(|a| {
            let from: Vec<(Meta, Vec<u8>)> = a.by_id(mailbox)?.messages.iter().filter(|(m, _)| uids.contains(&m.uid)).cloned().collect();
            let mut pairs = Vec::new();
            let mut uid_validity = 0;
            for (m, bytes) in from {
                let (validity, uid) = a.add(to, m.flags.clone(), m.internal_date, bytes)?;
                uid_validity = validity;
                pairs.push((m.uid, uid));
            }
            if remove {
                let modseq = a.tick();
                let b = a.by_id(mailbox)?;
                b.messages.retain(|(m, _)| !uids.contains(&m.uid));
                b.gone.extend(uids.iter().map(|u| (modseq, *u)));
            }
            Ok(Copied { uid_validity, pairs })
        })
    }

    async fn expunge(&mut self, mailbox: u32, uids: Vec<u32>) -> Result<Vec<u32>, Problem> {
        self.change(|a| {
            let modseq = a.tick();
            let b = a.by_id(mailbox)?;
            let gone: Vec<u32> = b.messages.iter().filter(|(m, _)| m.flags.deleted && uids.contains(&m.uid)).map(|(m, _)| m.uid).collect();
            b.messages.retain(|(m, _)| !gone.contains(&m.uid));
            b.gone.extend(gone.iter().map(|u| (modseq, *u)));
            Ok(gone)
        })
    }

    async fn append(&mut self, to: &str, flags: Flags, date: Option<i64>, message: Vec<u8>) -> Result<(u32, u32), Problem> {
        self.change(|a| a.add(to, flags, date.unwrap_or(1_700_000_000), message))
    }

    async fn quota(&mut self) -> Result<Quota, Problem> {
        self.look(|a| Ok(Quota { used: a.boxes.iter().flat_map(|b| &b.messages).map(|(m, _)| m.size as u64).sum(), limit: Some(1 << 30) }))
    }

    async fn changed(&mut self) {
        let _ = self.seen.changed().await;
    }

    fn room(&mut self, bytes: u32) -> Option<Box<dyn Send>> {
        let taken = self.shared.room.clone().try_acquire_many_owned(bytes).ok()?;
        Some(Box::new(taken))
    }

    async fn still(&mut self) -> bool {
        !self.shared.revoked.load(Ordering::SeqCst)
    }
}

/// A certificate for `name`, and the roots that trust it.
fn certificate(name: &str) -> (Arc<ServerConfig>, RootCertStore) {
    let c = rcgen::generate_simple_self_signed(vec![name.to_string()]).unwrap();
    let mut roots = RootCertStore::empty();
    roots.add(c.cert.der().clone()).unwrap();
    let provider = Arc::new(tokio_rustls::rustls::crypto::ring::default_provider());
    let config = ServerConfig::builder_with_provider(provider).with_safe_default_protocol_versions().unwrap().with_no_client_auth().with_single_cert(vec![c.cert.der().clone()], c.signing_key.serialize_der().try_into().unwrap()).unwrap();
    (Arc::new(config), roots)
}

async fn server(tls: Tls, plain_login: bool) -> (SocketAddr, Shared) {
    server_with(tls, plain_login, Timeouts::default()).await
}

async fn server_with(tls: Tls, plain_login: bool, timeouts: Timeouts) -> (SocketAddr, Shared) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let shared = Shared::new();
    let users = Arc::new(Users(shared.clone()));
    tokio::spawn(async move {
        loop {
            let (stream, peer) = listener.accept().await.unwrap();
            let (tls, users) = (tls.clone(), users.clone());
            tokio::spawn(async move {
                let config = Config { append_limit: 100_000, plain_login };
                let timeouts = Timeouts { idle_command: Duration::from_secs(5), ..timeouts };
                let _ = serve(stream, peer.ip(), tls, &config, timeouts, users.as_ref()).await;
            });
        }
    });
    (addr, shared)
}

trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}

struct Client {
    io: BufReader<Box<dyn Io>>,
    n: u32,
}

impl Client {
    async fn new(addr: SocketAddr) -> (Client, String) {
        let io: Box<dyn Io> = Box::new(TcpStream::connect(addr).await.unwrap());
        let mut c = Client { io: BufReader::new(io), n: 0 };
        let greeting = c.line().await;
        (c, greeting)
    }

    async fn logged_in(addr: SocketAddr) -> Client {
        let (mut c, _) = Client::new(addr).await;
        assert!(c.cmd("LOGIN ann@b.test secret").await.contains("OK [CAPABILITY"));
        c
    }

    async fn line(&mut self) -> String {
        let mut s = String::new();
        tokio::time::timeout(Duration::from_secs(5), self.io.read_line(&mut s)).await.expect("a line in time").unwrap();
        s
    }

    async fn send(&mut self, bytes: &str) {
        self.io.write_all(bytes.as_bytes()).await.unwrap();
        self.io.flush().await.unwrap();
    }

    /// Sends a command, and returns everything up to and including its tagged response.
    async fn cmd(&mut self, command: &str) -> String {
        self.n += 1;
        let tag = format!("a{}", self.n);
        self.send(&format!("{tag} {command}\r\n")).await;
        self.until(&tag).await
    }

    async fn until(&mut self, tag: &str) -> String {
        let mut all = String::new();
        loop {
            let line = self.line().await;
            assert!(!line.is_empty(), "the connection closed: {all}");
            all.push_str(&line);
            if line.starts_with(&format!("{tag} ")) {
                return all;
            }
        }
    }

    /// Appends a message with a synchronising literal.
    async fn append(&mut self, mailbox: &str, flags: &str, message: &str) -> String {
        self.n += 1;
        let tag = format!("a{}", self.n);
        self.send(&format!("{tag} APPEND {mailbox} {flags} {{{}}}\r\n", message.len())).await;
        assert!(self.line().await.starts_with('+'));
        self.send(&format!("{message}\r\n")).await;
        self.until(&tag).await
    }
}

fn message(subject: &str, body: &str) -> String {
    format!("From: Bob <bob@c.test>\r\nTo: ann@b.test\r\nSubject: {subject}\r\nMessage-ID: <{subject}@c.test>\r\nDate: Tue, 14 Nov 2023 22:13:20 +0000\r\n\r\n{body}\r\n")
}

#[tokio::test]
async fn logging_in() {
    let (addr, _) = server(Tls::None, true).await;
    let (mut c, greeting) = Client::new(addr).await;
    assert!(greeting.starts_with("* OK [CAPABILITY IMAP4REV1"), "{greeting}");
    assert!(greeting.contains("AUTH=PLAIN") && !greeting.contains("STARTTLS"), "{greeting}");
    assert!(c.cmd("SELECT INBOX").await.contains("BAD"));
    let wrong = c.cmd("LOGIN ann@b.test nope").await;
    assert!(wrong.contains("NO [AUTHENTICATIONFAILED]"), "{wrong}");
    // AUTHENTICATE PLAIN, with the initial response.
    let ok = c.cmd("AUTHENTICATE PLAIN AGFubkBiLnRlc3QAc2VjcmV0").await;
    assert!(ok.contains("OK [CAPABILITY") && !ok.contains("AUTH=PLAIN"), "{ok}");
    assert!(c.cmd("LOGIN ann@b.test secret").await.contains("BAD"));
    let out = c.cmd("LOGOUT").await;
    assert!(out.contains("* BYE") && out.contains("OK"), "{out}");
}

#[tokio::test]
async fn three_wrong_passwords_end_the_connection() {
    let (addr, _) = server(Tls::None, true).await;
    let (mut c, _) = Client::new(addr).await;
    c.cmd("LOGIN ann@b.test a").await;
    c.cmd("LOGIN ann@b.test b").await;
    c.n += 1;
    c.send("a3 LOGIN ann@b.test c\r\n").await;
    assert!(c.line().await.contains("NO [AUTHENTICATIONFAILED]"));
    assert!(c.line().await.starts_with("* BYE"));
    assert_eq!(c.line().await, "");
}

#[tokio::test]
async fn mailboxes_are_listed_created_renamed_and_deleted() {
    let (addr, _) = server(Tls::None, true).await;
    let mut c = Client::logged_in(addr).await;
    let list = c.cmd(r#"LIST "" "*""#).await;
    assert!(list.contains(r#"* LIST (\HasNoChildren) "/" INBOX"#), "{list}");
    assert!(list.contains(r#"* LIST (\Sent \HasNoChildren) "/" Sent"#), "{list}");
    let delimiter = c.cmd(r#"LIST "" """#).await;
    assert!(delimiter.contains(r#"* LIST (\Noselect) "/" """#), "{delimiter}");
    // "Récap", in modified UTF-7.
    assert!(c.cmd(r#"CREATE "R&AOk-cap/2024""#).await.contains("OK"));
    let exists = c.cmd(r#"CREATE "R&AOk-cap/2024""#).await;
    assert!(exists.contains("NO [ALREADYEXISTS]"), "{exists}");
    let list = c.cmd(r#"LIST "" "R%""#).await;
    assert!(!list.contains("2024"), "% doesn't cross the separator: {list}");
    let list = c.cmd(r#"LIST "" "R*""#).await;
    assert!(list.contains(r#""/" R&AOk-cap/2024"#), "{list}");
    assert!(c.cmd(r#"RENAME "R&AOk-cap/2024" Old"#).await.contains("OK"));
    assert!(c.cmd("ENABLE UTF8=ACCEPT").await.contains("* ENABLED UTF8=ACCEPT"));
    assert!(c.cmd(r#"CREATE "Récap""#).await.contains("OK"));
    let list = c.cmd(r#"LIST "" "*""#).await;
    assert!(list.contains("Récap") && list.contains("Old"), "{list}");
    assert!(c.cmd("DELETE Old").await.contains("OK"));
    assert!(c.cmd("DELETE Old").await.contains("NO [NONEXISTENT]"));
    assert!(c.cmd("DELETE INBOX").await.contains("NO [CANNOT]"));
    let status = c.cmd("STATUS INBOX (MESSAGES UIDNEXT UNSEEN)").await;
    assert!(status.contains("* STATUS INBOX (MESSAGES 0 UIDNEXT 1 UNSEEN 0)"), "{status}");
    assert!(c.cmd("NAMESPACE").await.contains(r#"* NAMESPACE (("" "/")) NIL NIL"#));
    let quota = c.cmd("GETQUOTAROOT INBOX").await;
    assert!(quota.contains(r#"* QUOTA "" (STORAGE 0 1048576)"#), "{quota}");
}

#[tokio::test]
async fn messages_are_appended_fetched_flagged_and_searched() {
    let (addr, _) = server(Tls::None, true).await;
    let mut c = Client::logged_in(addr).await;
    let appended = c.append("INBOX", r"(\Flagged)", &message("hello", "Hello Ann")).await;
    assert!(appended.contains("OK [APPENDUID 101 1]"), "{appended}");
    // A non-synchronising literal (LITERAL-).
    let second = message("again", "Hello again");
    c.send(&format!("x1 APPEND INBOX {{{}+}}\r\n{second}\r\n", second.len())).await;
    assert!(c.until("x1").await.contains("OK [APPENDUID 101 2]"));
    let selected = c.cmd("SELECT INBOX").await;
    for want in ["* 2 EXISTS", "[UIDVALIDITY 101]", "[UIDNEXT 3]", "[UNSEEN 1]", "[HIGHESTMODSEQ", "OK [READ-WRITE]", r"\*)]"] {
        assert!(selected.contains(want), "{want}: {selected}");
    }
    let fetched = c.cmd("FETCH 1 (FLAGS RFC822.SIZE ENVELOPE BODY.PEEK[HEADER.FIELDS (SUBJECT)])").await;
    assert!(fetched.contains(r"FLAGS (\Flagged)"), "{fetched}");
    assert!(fetched.contains(r#"("Bob" NIL "bob" "c.test")"#), "{fetched}");
    assert!(fetched.contains("Subject: hello"), "{fetched}");
    let body = c.cmd("FETCH 1 BODY[TEXT]").await;
    assert!(body.contains("Hello Ann") && body.contains(r"\Seen"), "{body}");
    let structure = c.cmd("UID FETCH 2 BODYSTRUCTURE").await;
    assert!(structure.contains(r#"("TEXT" "PLAIN""#) && structure.contains("UID 2"), "{structure}");
    let partial = c.cmd("FETCH 2 BODY.PEEK[]<0.4>").await;
    assert!(partial.contains("BODY[]<0> {4}\r\nFrom"), "{partial}");
    let stored = c.cmd(r"STORE 2 +FLAGS (\Answered $Important)").await;
    assert!(stored.contains(r"* 2 FETCH (FLAGS (\Answered $Important))"), "{stored}");
    assert!(c.cmd(r"STORE 1 -FLAGS.SILENT (\Flagged)").await.lines().count() == 1);
    assert!(c.cmd("SEARCH FLAGGED").await.contains("* SEARCH\r\n"));
    assert!(c.cmd("SEARCH UNSEEN").await.contains("* SEARCH 2\r\n"));
    assert!(c.cmd("SEARCH KEYWORD $Important").await.contains("* SEARCH 2\r\n"));
    assert!(c.cmd("SEARCH SUBJECT hello").await.contains("* SEARCH 1\r\n"));
    assert!(c.cmd("SEARCH BODY again").await.contains("* SEARCH 2\r\n"));
    assert!(c.cmd("UID SEARCH FROM bob").await.contains("* SEARCH 1 2\r\n"));
    assert!(c.cmd("FETCH 3 FLAGS").await.contains("BAD"));
    let examined = c.cmd("EXAMINE INBOX").await;
    assert!(examined.contains("OK [READ-ONLY]"), "{examined}");
    assert!(c.cmd(r"STORE 1 +FLAGS (\Deleted)").await.contains("NO"));
}

#[tokio::test]
async fn messages_are_copied_moved_and_expunged() {
    let (addr, _) = server(Tls::None, true).await;
    let mut c = Client::logged_in(addr).await;
    for s in ["one", "two", "three"] {
        c.append("INBOX", "()", &message(s, s)).await;
    }
    c.cmd("SELECT INBOX").await;
    let copied = c.cmd("COPY 1:2 Archive").await;
    assert!(copied.contains("OK [COPYUID 103 1:2 1:2]"), "{copied}");
    assert!(c.cmd("COPY 1 Nowhere").await.contains("NO [TRYCREATE]"));
    let moved = c.cmd("UID MOVE 2 Trash").await;
    assert!(moved.contains("* OK [COPYUID 104 2 1]") && moved.contains("* 2 EXPUNGE"), "{moved}");
    c.cmd(r"STORE 1 +FLAGS (\Deleted)").await;
    let expunged = c.cmd("EXPUNGE").await;
    assert!(expunged.contains("* 1 EXPUNGE"), "{expunged}");
    let status = c.cmd("STATUS INBOX (MESSAGES)").await;
    assert!(status.contains("(MESSAGES 1)"), "{status}");
    // CLOSE expunges without saying so.
    c.cmd(r"STORE 1 +FLAGS (\Deleted)").await;
    assert_eq!(c.cmd("CLOSE").await.lines().count(), 1);
    assert!(c.cmd("STATUS INBOX (MESSAGES)").await.contains("(MESSAGES 0)"));
    assert!(c.cmd("FETCH 1 FLAGS").await.contains("BAD"));
}

#[tokio::test]
async fn idle_hears_of_new_mail_and_of_other_connections_changes() {
    let (addr, _) = server(Tls::None, true).await;
    let mut a = Client::logged_in(addr).await;
    let mut b = Client::logged_in(addr).await;
    b.append("INBOX", "()", &message("first", "1")).await;
    a.cmd("SELECT INBOX").await;
    b.cmd("SELECT INBOX").await;
    a.send("i1 IDLE\r\n").await;
    assert!(a.line().await.starts_with('+'));
    b.append("INBOX", "()", &message("second", "2")).await;
    assert_eq!(a.line().await, "* 2 EXISTS\r\n");
    b.cmd(r"STORE 1 +FLAGS (\Seen)").await;
    assert_eq!(a.line().await, "* 1 FETCH (FLAGS (\\Seen))\r\n");
    a.send("DONE\r\n").await;
    assert!(a.until("i1").await.contains("OK"));
    // NOOP tells of what happened since.
    b.cmd(r"STORE 2 +FLAGS (\Deleted)").await;
    b.cmd("EXPUNGE").await;
    let noop = a.cmd("NOOP").await;
    assert!(noop.contains("* 2 EXPUNGE"), "{noop}");
}

#[tokio::test]
async fn condstore_and_qresync() {
    let (addr, _) = server(Tls::None, true).await;
    let mut a = Client::logged_in(addr).await;
    let mut b = Client::logged_in(addr).await;
    for s in ["one", "two", "three"] {
        a.append("INBOX", "()", &message(s, s)).await;
    }
    assert!(a.cmd("ENABLE QRESYNC").await.contains("* ENABLED QRESYNC"));
    let selected = a.cmd("SELECT INBOX").await;
    let highest: u64 = selected.split("[HIGHESTMODSEQ ").nth(1).unwrap().split(']').next().unwrap().parse().unwrap();
    let fetched = a.cmd("FETCH 1 (FLAGS MODSEQ)").await;
    assert!(fetched.contains("MODSEQ ("), "{fetched}");
    b.cmd("SELECT INBOX").await;
    b.cmd(r"STORE 1 +FLAGS (\Flagged)").await;
    // The client hasn't heard of that change, so its store is refused.
    let refused = a.cmd(&format!(r"UID STORE 1,2 (UNCHANGEDSINCE {highest}) +FLAGS (\Seen)")).await;
    assert!(refused.contains("[MODIFIED 1]"), "{refused}");
    let changed = a.cmd(&format!("UID FETCH 1:* FLAGS (CHANGEDSINCE {highest})")).await;
    assert!(changed.contains("UID 1") && changed.contains("UID 2") && !changed.contains("UID 3"), "{changed}");
    a.cmd("UNSELECT").await;
    b.cmd(r"STORE 3 +FLAGS (\Deleted)").await;
    b.cmd("EXPUNGE").await;
    let resync = a.cmd(&format!("SELECT INBOX (QRESYNC (101 {highest}))")).await;
    assert!(resync.contains("* VANISHED (EARLIER) 3"), "{resync}");
    assert!(resync.contains(r"* 1 FETCH (FLAGS (\Flagged) UID 1") && resync.contains(r"* 2 FETCH (FLAGS (\Seen) UID 2"), "{resync}");
    let closed = a.cmd("SELECT Archive").await;
    assert!(closed.contains("* OK [CLOSED]"), "{closed}");
    // With QRESYNC, expunges are told as VANISHED.
    a.cmd("SELECT INBOX").await;
    b.cmd(r"STORE 2 +FLAGS (\Deleted)").await;
    b.cmd("EXPUNGE").await;
    assert!(a.cmd("NOOP").await.contains("* VANISHED 2"));
}

#[tokio::test]
async fn literals_too_large_are_refused() {
    let (addr, _) = server(Tls::None, true).await;
    let mut c = Client::logged_in(addr).await;
    c.send("b1 APPEND INBOX {200000}\r\n").await;
    let refused = c.line().await;
    assert!(refused.starts_with("b1 NO [TOOBIG]"), "{refused}");
    // The connection carries on.
    assert!(c.cmd("NOOP").await.contains("OK"));
    c.send("b2 APPEND INBOX {5000+}\r\n").await;
    assert!(c.line().await.starts_with("* BYE"));
}

#[tokio::test]
async fn little_is_taken_before_login() {
    let (addr, _) = server(Tls::None, true).await;
    let (mut c, _) = Client::new(addr).await;
    // Small enough to append, but nobody has logged in.
    c.send("a1 LOGIN {50000}\r\n").await;
    let refused = c.line().await;
    assert!(refused.starts_with("a1 NO [TOOBIG]"), "refused before it's sent: {refused}");
    // Nor does a long line, or many small literals, get in another way.
    let long = "x".repeat(20_000);
    c.send(&format!("a2 LOGIN ann@b.test {long}\r\n")).await;
    assert!(c.line().await.contains("BAD"));
    let small = format!("{{4000+}}\r\n{}", "x".repeat(4000));
    c.send(&format!("a3 LOGIN {small} {small} {small}\r\n")).await;
    assert!(c.line().await.starts_with("a3 BAD"));
    c.send("a4 LOGIN {10}\r\n").await;
    assert!(c.line().await.starts_with('+'));
    c.send("ann@b.test {6}\r\n").await;
    assert!(c.line().await.starts_with('+'));
    c.send("secret\r\n").await;
    assert!(c.until("a4").await.contains("OK [CAPABILITY"));
}

#[tokio::test]
async fn commands_sent_with_the_login_are_answered() {
    let (addr, _) = server(Tls::None, true).await;
    let (mut c, _) = Client::new(addr).await;
    c.send("a LOGIN {10+}\r\nann@b.test secret\r\nb SELECT INBOX\r\nc APPEND INBOX {5+}\r\nHello\r\nd NOOP\r\n").await;
    for tag in ["a", "b", "c", "d"] {
        let answer = c.until(tag).await;
        assert!(answer.contains(&format!("{tag} OK")), "{answer}");
    }
}

#[tokio::test]
async fn logging_in_has_one_limit_in_all() {
    let (addr, _) = server_with(Tls::None, true, Timeouts { login: Duration::from_millis(600), ..Timeouts::default() }).await;
    // A little at a time, and without ever pausing.
    for (bytes, pause) in [("x", 100), ("a NOOP\r\n", 0)] {
        let (c, _) = Client::new(addr).await;
        let began = std::time::Instant::now();
        let (mut read, mut write) = tokio::io::split(c.io.into_inner());
        let sending = tokio::spawn(async move {
            while write.write_all(bytes.as_bytes()).await.is_ok() {
                tokio::time::sleep(Duration::from_millis(pause)).await;
            }
        });
        let mut all = Vec::new();
        let _ = tokio::time::timeout(Duration::from_secs(5), tokio::io::AsyncReadExt::read_to_end(&mut read, &mut all)).await.expect("closed in time");
        assert!(began.elapsed() >= Duration::from_millis(500), "{bytes:?}: {:?}", began.elapsed());
        sending.abort();
    }
    // Nobody who has logged in is hurried.
    let mut c = Client::logged_in(addr).await;
    tokio::time::sleep(Duration::from_millis(900)).await;
    assert!(c.cmd("NOOP").await.contains("OK"));
}

#[tokio::test]
async fn literals_wait_for_room() {
    let (addr, shared) = server_with(Tls::None, true, Timeouts { command: Duration::from_secs(2), ..Timeouts::default() }).await;
    let (mut a, mut b, mut c) = (Client::logged_in(addr).await, Client::logged_in(addr).await, Client::logged_in(addr).await);
    let body = "x".repeat(90_000);
    for c in [&mut a, &mut b] {
        c.send("x APPEND INBOX {90000}\r\n").await;
        assert!(c.line().await.starts_with('+'));
    }
    c.send("x APPEND INBOX {90000}\r\n").await;
    let refused = c.line().await;
    assert!(refused.starts_with("x NO [LIMIT]"), "{refused}");
    // Small ones need none, and the connection carries on.
    assert!(c.append("INBOX", "()", "Hello").await.contains("OK [APPENDUID"));
    // One finishes: there's room.
    a.send(&format!("{body}\r\n")).await;
    assert!(a.until("x").await.contains("OK [APPENDUID"));
    assert!(c.append("INBOX", "()", &body).await.contains("OK [APPENDUID"));
    // One stops half way, and is sent away: its room comes back.
    b.send("half").await;
    assert!(b.line().await.starts_with("* BYE"));
    assert_eq!(b.line().await, "");
    tokio::time::timeout(Duration::from_secs(5), shared.room.acquire_many(200_000)).await.expect("all given back").unwrap().forget();
}

#[tokio::test]
async fn a_fetch_is_sent_as_it_is_made() {
    let (addr, shared) = server_with(Tls::None, true, Timeouts { write: Duration::from_millis(500), ..Timeouts::default() }).await;
    let large = message("Large", &"0123456789abcdef".repeat(1 << 16));
    for _ in 0..60 {
        shared.account.lock().unwrap().add("INBOX", Flags::default(), 1_700_000_000, large.clone().into_bytes()).unwrap();
    }
    // A client that doesn't read is sent away, long before every message has been looked at.
    let mut idle = Client::logged_in(addr).await;
    assert!(idle.cmd("SELECT INBOX").await.contains("60 EXISTS"));
    idle.send("x FETCH 1:* (FLAGS BODY.PEEK[])\r\n").await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let served = shared.served.load(Ordering::SeqCst);
    assert!(served < 40, "{served} messages were read for a client that takes none");
    let mut rest = Vec::new();
    let _ = tokio::io::AsyncReadExt::read_to_end(&mut idle.io, &mut rest).await;
    assert!(rest.len() < 60 * large.len(), "the connection was closed");
    assert_eq!(shared.served.load(Ordering::SeqCst), served);

    // One that is slow, but goes on reading, has them all.
    let mut slow = Client::logged_in(addr).await;
    slow.cmd("SELECT INBOX").await;
    slow.send("x FETCH 1:20 (UID BODY.PEEK[])\r\n").await;
    let mut took = 0;
    let mut all = String::new();
    while !all.ends_with("x OK FETCH done\r\n") {
        let line = slow.line().await;
        took += line.len();
        if line.len() < 100 {
            all.push_str(&line);
        } else {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
    assert!(took > 20 * large.len());
    assert_eq!(all.matches(&format!("BODY[] {{{}}}", large.len())).count(), 20, "{all}");
    assert!(all.starts_with("* 1 FETCH (UID 1 BODY[]") && all.contains("* 20 FETCH (UID 20 BODY[]"), "{all}");
}

#[tokio::test]
async fn an_item_asked_for_again_is_answered_once() {
    let (addr, _) = server(Tls::None, true).await;
    let mut c = Client::logged_in(addr).await;
    c.append("INBOX", "()", &message("Once", "hello there")).await;
    c.cmd("SELECT INBOX").await;
    let all = c.cmd("FETCH 1 (BODY[] FLAGS BODY[] BODY.PEEK[] BODY[TEXT] BODY[TEXT]<0.5> FLAGS)").await;
    assert_eq!((all.matches("BODY[] {").count(), all.matches("BODY[TEXT] {").count(), all.matches("BODY[TEXT]<0> ").count(), all.matches("FLAGS (").count()), (1, 1, 1, 1), "{all}");
    assert!(all.contains("\\Seen"), "asking without PEEK counts as reading: {all}");
}

#[tokio::test]
async fn any_pattern_and_any_name_will_do() {
    let (addr, _) = server(Tls::None, true).await;
    let mut c = Client::logged_in(addr).await;
    let long = "a".repeat(200);
    assert!(c.cmd(&format!("CREATE {long}")).await.contains("OK"));
    // Each star tried again for every place would never end.
    let answer = c.cmd(&format!("LIST \"\" \"{}b\"", "*a".repeat(100))).await;
    assert!(answer.contains("OK") && !answer.contains("* LIST"), "{answer}");
    assert!(c.cmd(&format!("LIST \"\" \"{}\"", "*a".repeat(100))).await.contains(&long));
    assert!(c.cmd(&format!("LIST \"\" \"{}\"", "*".repeat(1025))).await.contains("BAD"));
    // 日本語, whose fifth byte is inside a character.
    assert!(c.cmd("CREATE &ZeVnLIqe-").await.contains("OK"));
    assert!(c.cmd("LIST \"\" *").await.contains("&ZeVnLIqe-"));
    assert!(c.cmd("LIST \"\" &ZeVnLIqe-").await.contains("* LIST"));
    assert!(c.cmd("SELECT &ZeVnLIqe-").await.contains("OK"));
}

#[tokio::test]
async fn a_password_taken_back_ends_its_connections() {
    let (addr, shared) = server(Tls::None, true).await;
    let mut c = Client::logged_in(addr).await;
    shared.revoked.store(true, Ordering::SeqCst);
    c.send("c1 NOOP\r\n").await;
    assert!(c.line().await.starts_with("* BYE"));
    assert_eq!(c.line().await, "");
}

#[tokio::test]
async fn logins_need_tls_which_starttls_gives() {
    let (config, roots) = certificate("imap.b.test");
    let (addr, _) = server(Tls::Starttls(config), false).await;
    let (mut c, greeting) = Client::new(addr).await;
    assert!(greeting.contains("STARTTLS") && greeting.contains("LOGINDISABLED") && !greeting.contains("AUTH=PLAIN"), "{greeting}");
    assert!(c.cmd("LOGIN ann@b.test secret").await.contains("NO [PRIVACYREQUIRED]"));
    assert!(c.cmd("STARTTLS").await.contains("OK"));
    let tls = ClientConfig::builder_with_provider(Arc::new(tokio_rustls::rustls::crypto::ring::default_provider())).with_safe_default_protocol_versions().unwrap().with_root_certificates(roots).with_no_client_auth();
    let plain = c.io.into_inner();
    let secure = tokio_rustls::TlsConnector::from(Arc::new(tls)).connect(ServerName::try_from("imap.b.test").unwrap(), plain).await.unwrap();
    let mut c = Client { io: BufReader::new(Box::new(secure) as Box<dyn Io>), n: 10 };
    let caps = c.cmd("CAPABILITY").await;
    assert!(caps.contains("AUTH=PLAIN") && !caps.contains("STARTTLS"), "{caps}");
    // AUTHENTICATE PLAIN, waiting to be asked.
    c.send("d1 AUTHENTICATE PLAIN\r\n").await;
    assert!(c.line().await.starts_with('+'));
    c.send("AGFubkBiLnRlc3QAc2VjcmV0\r\n").await;
    assert!(c.until("d1").await.contains("OK [CAPABILITY"));
}

#[tokio::test]
async fn implicit_tls() {
    let (config, roots) = certificate("imap.b.test");
    let (addr, _) = server(Tls::Implicit(config), false).await;
    let tls = ClientConfig::builder_with_provider(Arc::new(tokio_rustls::rustls::crypto::ring::default_provider())).with_safe_default_protocol_versions().unwrap().with_root_certificates(roots).with_no_client_auth();
    let plain = TcpStream::connect(addr).await.unwrap();
    let secure = tokio_rustls::TlsConnector::from(Arc::new(tls)).connect(ServerName::try_from("imap.b.test").unwrap(), plain).await.unwrap();
    let mut c = Client { io: BufReader::new(Box::new(secure) as Box<dyn Io>), n: 0 };
    let greeting = c.line().await;
    assert!(greeting.contains("AUTH=PLAIN") && !greeting.contains("STARTTLS"), "{greeting}");
    assert!(c.cmd("LOGIN ann@b.test secret").await.contains("OK"));
}

/// Python's imaplib, a client we didn't write, over TLS. Says "skipped", and passes, without
/// python3.
#[tokio::test(flavor = "multi_thread")]
async fn python_s_imaplib_reads_and_files_mail() {
    if std::process::Command::new("python3").arg("--version").output().is_err() {
        eprintln!("skipped: no python3");
        return;
    }
    let c = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
    let provider = Arc::new(tokio_rustls::rustls::crypto::ring::default_provider());
    let config = ServerConfig::builder_with_provider(provider).with_safe_default_protocol_versions().unwrap().with_no_client_auth().with_single_cert(vec![c.cert.der().clone()], c.signing_key.serialize_der().try_into().unwrap()).unwrap();
    let dir = std::env::temp_dir().join(format!("haplak-imap-interop-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let ca = dir.join("ca.pem");
    std::fs::write(&ca, c.cert.pem()).unwrap();
    let (implicit, _) = server(Tls::Implicit(Arc::new(config.clone())), false).await;
    let (starttls, _) = server(Tls::Starttls(Arc::new(config)), false).await;
    let script = r#"
import imaplib, ssl, sys, email
ca, implicit, starttls = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])
ctx = ssl.create_default_context(cafile=ca)
m = imaplib.IMAP4_SSL("localhost", implicit, ssl_context=ctx)
assert b"MOVE" in m.capability()[1][0], m.capability()
m.login("ann@b.test", "secret")
typ, boxes = m.list()
assert typ == "OK" and any(b"\\Sent" in b for b in boxes), boxes
# "Projets/Été", in modified UTF-7, which imaplib leaves to its caller.
assert m.create("Projets/&AMk-t&AOk-")[0] == "OK"
assert any(b"Projets/&AMk-t&AOk-" in b for b in m.list()[1]), m.list()
msg = b"From: Bob <bob@c.test>\r\nTo: ann@b.test\r\nSubject: =?utf-8?q?caf=C3=A9?=\r\nContent-Type: multipart/mixed; boundary=x\r\n\r\n--x\r\nContent-Type: text/plain\r\n\r\nHello\r\n--x\r\nContent-Type: application/pdf; name=a.pdf\r\nContent-Transfer-Encoding: base64\r\n\r\nJVBERi0=\r\n--x--\r\n"
typ, data = m.append("INBOX", r"(\Flagged)", imaplib.Time2Internaldate(1700000000), msg)
assert typ == "OK" and b"APPENDUID" in data[0], data
typ, data = m.select("INBOX")
assert data == [b"1"], data
typ, data = m.fetch("1", "(FLAGS RFC822.SIZE ENVELOPE BODYSTRUCTURE)")
first = data[0] if isinstance(data[0], bytes) else data[0][0]
assert b"\\Flagged" in first and b'"application" "pdf"'.upper() in first.upper(), data
typ, data = m.fetch("1", "(RFC822)")
parsed = email.message_from_bytes(data[0][1])
assert parsed["Subject"] == "=?utf-8?q?caf=C3=A9?=" and parsed.is_multipart(), parsed
typ, data = m.fetch("1", "(BODY.PEEK[2])")
assert data[0][1] == b"JVBERi0=", data
typ, data = m.search(None, "SEEN")
assert data == [b"1"], data
m.store("1", "+FLAGS", r"(\Answered $Forwarded)")
typ, data = m.fetch("1", "(FLAGS)")
assert b"$Forwarded" in data[0] and b"\\Answered" in data[0], data
assert m.uid("COPY", "1", "Archive")[0] == "OK"
assert m.uid("MOVE", "1", "Trash")[0] == "OK"
# COPY's COPYUID, and MOVE's, which comes untagged.
copyuid = m.response("COPYUID")
assert copyuid[1] == [b"103 1 1", b"104 1 1"], copyuid
assert m.status("Trash", "(MESSAGES)")[1] == [b"Trash (MESSAGES 1)"], m.status("Trash", "(MESSAGES)")
assert m.status("INBOX", "(MESSAGES)")[1] == [b"INBOX (MESSAGES 0)"]
assert m.namespace()[0] == "OK"
assert m.getquotaroot("INBOX")[0] == "OK"
m.select("Archive")
m.store("1", "+FLAGS", r"(\Deleted)")
assert m.expunge()[1] == [b"1"]
m.close()
m.logout()
s = imaplib.IMAP4("localhost", starttls)
try:
    s.login("ann@b.test", "secret")
    raise SystemExit("logged in without TLS")
except imaplib.IMAP4.error:
    pass
s.starttls(ssl_context=ctx)
s.login("ann@b.test", "secret")
assert s.select("Trash")[1] == [b"0"], "another server, with its own store"
s.logout()
print("imaplib: all well")
"#;
    let (ca, a, b) = (ca.display().to_string(), implicit.port().to_string(), starttls.port().to_string());
    let out = tokio::task::spawn_blocking(move || std::process::Command::new("python3").args(["-I", "-c", script, &ca, &a, &b]).output().unwrap()).await.unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    let (stdout, stderr) = (String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success() && stdout.contains("all well"), "{stdout}\n{stderr}");
}
