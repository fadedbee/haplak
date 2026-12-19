//! The server against an inbox kept in memory, driven by a client that writes POP3 by hand.

use haplak_pop3::{Config, Item, Maildrop, Refused, Server, Timeouts, Tls, Unavailable, serve};
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::rustls::pki_types::ServerName;
use tokio_rustls::rustls::{ClientConfig, RootCertStore, ServerConfig};

/// Each message's UID, bytes, and whether it has been read.
type Messages = Vec<(String, Vec<u8>, bool)>;

#[derive(Clone, Default)]
struct Inbox {
    messages: Arc<Mutex<Messages>>,
    revoked: Arc<AtomicBool>,
}

struct Users(Inbox);

impl Server for Users {
    type Maildrop = Inbox;

    async fn login(&self, _: IpAddr, username: &str, password: &str) -> Result<Inbox, Refused> {
        if username == "ann@b.test" && password == "abcd efgh" { Ok(self.0.clone()) } else { Err(Refused::Wrong) }
    }
}

impl Maildrop for Inbox {
    async fn list(&mut self) -> Result<Vec<Item>, Unavailable> {
        Ok(self.messages.lock().unwrap().iter().map(|(uid, bytes, _)| Item { uid: uid.clone(), size: bytes.len() as u64 }).collect())
    }

    async fn message(&mut self, uid: &str) -> Result<Option<Vec<u8>>, Unavailable> {
        Ok(self.messages.lock().unwrap().iter().find(|m| m.0 == uid).map(|m| m.1.clone()))
    }

    async fn quit(&mut self, delete: Vec<String>, read: Vec<String>) -> Result<(), Unavailable> {
        let mut all = self.messages.lock().unwrap();
        all.retain(|m| !delete.contains(&m.0));
        all.iter_mut().filter(|m| read.contains(&m.0)).for_each(|m| m.2 = true);
        Ok(())
    }

    async fn still(&mut self) -> bool {
        !self.revoked.load(Ordering::SeqCst)
    }
}

fn certificate(name: &str) -> (Arc<ServerConfig>, RootCertStore) {
    let c = rcgen::generate_simple_self_signed(vec![name.to_string()]).unwrap();
    let mut roots = RootCertStore::empty();
    roots.add(c.cert.der().clone()).unwrap();
    let provider = Arc::new(tokio_rustls::rustls::crypto::ring::default_provider());
    let config = ServerConfig::builder_with_provider(provider).with_safe_default_protocol_versions().unwrap().with_no_client_auth().with_single_cert(vec![c.cert.der().clone()], c.signing_key.serialize_der().try_into().unwrap()).unwrap();
    (Arc::new(config), roots)
}

async fn server(tls: Tls, plain_login: bool) -> (SocketAddr, Inbox) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let inbox = Inbox::default();
    inbox.messages.lock().unwrap().extend([
        ("u1".to_string(), b"Subject: one\r\n\r\nFirst\r\n.hidden dot\r\nthird line\r\n".to_vec(), false),
        ("u2".to_string(), b"Subject: two\r\n\r\nSecond\r\n".to_vec(), false),
    ]);
    let users = Arc::new(Users(inbox.clone()));
    tokio::spawn(async move {
        loop {
            let (stream, peer) = listener.accept().await.unwrap();
            let (tls, users) = (tls.clone(), users.clone());
            tokio::spawn(async move {
                let _ = serve(stream, peer.ip(), tls, &Config { plain_login }, Timeouts::default(), users.as_ref()).await;
            });
        }
    });
    (addr, inbox)
}

trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}

struct Client(BufReader<Box<dyn Io>>);

impl Client {
    async fn line(&mut self) -> String {
        let mut s = String::new();
        tokio::time::timeout(std::time::Duration::from_secs(5), self.0.read_line(&mut s)).await.unwrap().unwrap();
        s
    }

    async fn say(&mut self, line: &str) -> String {
        self.0.write_all(format!("{line}\r\n").as_bytes()).await.unwrap();
        self.0.flush().await.unwrap();
        self.line().await
    }

    /// The rest of a multi-line reply, to its dot.
    async fn rest(&mut self) -> String {
        let mut all = String::new();
        loop {
            let line = self.line().await;
            if line == ".\r\n" {
                return all;
            }
            all.push_str(&line);
        }
    }
}

async fn connect(addr: SocketAddr) -> Client {
    let mut c = Client(BufReader::new(Box::new(TcpStream::connect(addr).await.unwrap())));
    assert!(c.line().await.starts_with("+OK"));
    c
}

#[tokio::test]
async fn messages_are_listed_fetched_and_deleted_at_quit() {
    let (addr, inbox) = server(Tls::None, true).await;
    let mut c = connect(addr).await;
    assert!(c.say("STAT").await.starts_with("-ERR"));
    assert!(c.say("USER ann@b.test").await.starts_with("+OK"));
    assert!(c.say("PASS nope").await.starts_with("-ERR [AUTH]"));
    c.say("USER ann@b.test").await;
    assert_eq!(c.say("PASS abcd efgh").await, "+OK 2 messages (72 octets)\r\n");
    assert_eq!(c.say("STAT").await, "+OK 2 72\r\n");
    assert!(c.say("LIST").await.starts_with("+OK"));
    assert_eq!(c.rest().await, "1 48\r\n2 24\r\n");
    assert!(c.say("UIDL").await.starts_with("+OK"));
    assert_eq!(c.rest().await, "1 u1\r\n2 u2\r\n");
    assert_eq!(c.say("UIDL 2").await, "+OK 2 u2\r\n");
    assert!(c.say("RETR 1").await.starts_with("+OK 48 octets"));
    assert_eq!(c.rest().await, "Subject: one\r\n\r\nFirst\r\n..hidden dot\r\nthird line\r\n");
    assert!(c.say("TOP 1 1").await.starts_with("+OK"));
    assert_eq!(c.rest().await, "Subject: one\r\n\r\nFirst\r\n");
    assert!(c.say("DELE 2").await.starts_with("+OK"));
    assert!(c.say("RETR 2").await.starts_with("-ERR"));
    assert!(c.say("RETR 3").await.starts_with("-ERR"));
    assert_eq!(c.say("STAT").await, "+OK 1 48\r\n");
    assert!(c.say("RSET").await.starts_with("+OK 2"));
    c.say("DELE 2").await;
    assert!(c.say("QUIT").await.starts_with("+OK"));
    assert_eq!(c.line().await, "");
    let left = inbox.messages.lock().unwrap().clone();
    assert_eq!(left.len(), 1);
    assert!(left[0].2, "what was read is marked read");
}

#[tokio::test]
async fn a_connection_dropped_without_quit_deletes_nothing() {
    let (addr, inbox) = server(Tls::None, true).await;
    let mut c = connect(addr).await;
    assert!(c.say("AUTH PLAIN AGFubkBiLnRlc3QAYWJjZCBlZmdo").await.starts_with("+OK"));
    c.say("DELE 1").await;
    drop(c);
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert_eq!(inbox.messages.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn three_wrong_passwords_end_the_connection_and_a_revoked_one_ends_it_too() {
    let (addr, inbox) = server(Tls::None, true).await;
    let mut c = connect(addr).await;
    for _ in 0..3 {
        c.say("USER ann@b.test").await;
        assert!(c.say("PASS wrong").await.starts_with("-ERR [AUTH]"));
    }
    assert_eq!(c.line().await, "");
    let mut c = connect(addr).await;
    c.say("USER ann@b.test").await;
    c.say("PASS abcd efgh").await;
    inbox.revoked.store(true, Ordering::SeqCst);
    assert!(c.say("STAT").await.starts_with("-ERR [SYS/PERM]"));
    assert_eq!(c.line().await, "");
}

#[tokio::test]
async fn logins_need_tls_which_stls_gives() {
    let (config, roots) = certificate("pop.b.test");
    let (addr, _) = server(Tls::Starttls(config), false).await;
    let mut c = connect(addr).await;
    assert!(c.say("CAPA").await.starts_with("+OK"));
    let caps = c.rest().await;
    assert!(caps.contains("STLS") && !caps.contains("USER") && !caps.contains("SASL"), "{caps}");
    assert!(c.say("USER ann@b.test").await.starts_with("-ERR [AUTH]"));
    // A command sent with STLS, before the handshake, is never read (RFC 2595's injection).
    c.0.write_all(b"STLS\r\nUSER mallory\r\n").await.unwrap();
    assert!(c.line().await.starts_with("+OK"));
    let tls = ClientConfig::builder_with_provider(Arc::new(tokio_rustls::rustls::crypto::ring::default_provider())).with_safe_default_protocol_versions().unwrap().with_root_certificates(roots).with_no_client_auth();
    let plain = c.0.into_inner();
    let secure = tokio_rustls::TlsConnector::from(Arc::new(tls)).connect(ServerName::try_from("pop.b.test").unwrap(), plain).await.unwrap();
    let mut c = Client(BufReader::new(Box::new(secure)));
    assert!(c.say("PASS abcd efgh").await.starts_with("-ERR USER first"));
    assert!(c.say("CAPA").await.starts_with("+OK"));
    let caps = c.rest().await;
    assert!(caps.contains("USER") && caps.contains("SASL PLAIN") && !caps.contains("STLS"), "{caps}");
    assert_eq!(c.say("AUTH PLAIN").await, "+ \r\n");
    assert!(c.say("AGFubkBiLnRlc3QAYWJjZCBlZmdo").await.starts_with("+OK 2 messages"));
}

#[tokio::test]
async fn implicit_tls() {
    let (config, roots) = certificate("pop.b.test");
    let (addr, _) = server(Tls::Implicit(config), false).await;
    let tls = ClientConfig::builder_with_provider(Arc::new(tokio_rustls::rustls::crypto::ring::default_provider())).with_safe_default_protocol_versions().unwrap().with_root_certificates(roots).with_no_client_auth();
    let secure = tokio_rustls::TlsConnector::from(Arc::new(tls)).connect(ServerName::try_from("pop.b.test").unwrap(), TcpStream::connect(addr).await.unwrap()).await.unwrap();
    let mut c = Client(BufReader::new(Box::new(secure)));
    assert!(c.line().await.starts_with("+OK"));
    c.say("USER ann@b.test").await;
    assert!(c.say("PASS abcd efgh").await.starts_with("+OK"));
}

/// Python's poplib, a client we didn't write, over TLS. Says "skipped", and passes, without
/// python3.
#[tokio::test(flavor = "multi_thread")]
async fn python_s_poplib_fetches_and_deletes() {
    if std::process::Command::new("python3").arg("--version").output().is_err() {
        eprintln!("skipped: no python3");
        return;
    }
    let c = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
    let provider = Arc::new(tokio_rustls::rustls::crypto::ring::default_provider());
    let config = Arc::new(ServerConfig::builder_with_provider(provider).with_safe_default_protocol_versions().unwrap().with_no_client_auth().with_single_cert(vec![c.cert.der().clone()], c.signing_key.serialize_der().try_into().unwrap()).unwrap());
    let dir = std::env::temp_dir().join(format!("haplak-pop3-interop-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let ca = dir.join("ca.pem");
    std::fs::write(&ca, c.cert.pem()).unwrap();
    let (implicit, inbox) = server(Tls::Implicit(config.clone()), false).await;
    let (starttls, _) = server(Tls::Starttls(config), false).await;
    let script = r#"
import poplib, ssl, sys
ca, implicit, starttls = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])
ctx = ssl.create_default_context(cafile=ca)
p = poplib.POP3_SSL("localhost", implicit, context=ctx)
caps = p.capa()
assert "UIDL" in caps and "TOP" in caps and "USER" in caps, caps
p.user("ann@b.test")
p.pass_("abcd efgh")
assert p.stat() == (2, 72), p.stat()
assert p.uidl()[1] == [b"1 u1", b"2 u2"], p.uidl()
resp, lines, octets = p.retr(1)
assert lines == [b"Subject: one", b"", b"First", b".hidden dot", b"third line"], lines
assert p.top(2, 0)[1] == [b"Subject: two", b""], p.top(2, 0)
p.dele(2)
p.quit()
s = poplib.POP3("localhost", starttls)
assert "STLS" in s.capa()
s.stls(context=ctx)
s.user("ann@b.test")
s.pass_("abcd efgh")
assert s.stat()[0] == 2
s.quit()
print("poplib: all well")
"#;
    let (ca, a, b) = (ca.display().to_string(), implicit.port().to_string(), starttls.port().to_string());
    let out = tokio::task::spawn_blocking(move || std::process::Command::new("python3").args(["-I", "-c", script, &ca, &a, &b]).output().unwrap()).await.unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    let (stdout, stderr) = (String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success() && stdout.contains("all well"), "{stdout}\n{stderr}");
    let left = inbox.messages.lock().unwrap().clone();
    assert_eq!(left.iter().map(|m| (m.0.as_str(), m.2)).collect::<Vec<_>>(), [("u1", true)]);
}
