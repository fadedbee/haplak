//! Our client and server over real sockets, and clients that don't keep to the rules.

use haplak_smtp::client::{Client, Credentials as Login, Envelope, Host, Security, deliver, relay};
use haplak_smtp::core::address::Address;
use haplak_smtp::core::mta_sts::Policy;
use haplak_smtp::core::reply::Reply;
use haplak_smtp::server::{Answer, Config, Credentials, Handler, Kind, Mailbox, Recipient, Sender, Timeouts, Tls, serve};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::rustls::{RootCertStore, ServerConfig};

#[derive(Clone, Debug, PartialEq)]
struct Got {
    from: Option<String>,
    to: Vec<String>,
    body: Vec<u8>,
    tls: bool,
    user: Option<String>,
}

type Store = Arc<Mutex<Vec<Got>>>;

/// Takes mail for anyone@b.test but `no@`, and keeps it.
struct Keep {
    store: Store,
    now: Got,
}

impl Keep {
    fn new(store: Store) -> Keep {
        Keep { store, now: Got { from: None, to: vec![], body: vec![], tls: false, user: None } }
    }
}

impl Handler for Keep {
    async fn helo(&mut self, _: &str, tls: bool) -> Answer {
        self.now.tls = tls;
        Answer::Yes
    }
    async fn login(&mut self, c: Credentials) -> Answer {
        if c.password != "pw" {
            return Answer::Say(Reply::new(535, (5, 7, 8), "Wrong name or password"));
        }
        self.now.user = Some(c.username);
        Answer::Yes
    }
    async fn mail(&mut self, s: Sender) -> Answer {
        self.now.from = s.address.map(|a| a.to_string());
        Answer::Yes
    }
    async fn rcpt(&mut self, r: Recipient) -> Answer {
        match r.mailbox {
            Mailbox::Address(a) if a.local() == "no" => return Answer::Say(Reply::new(550, (5, 1, 1), "No such mailbox")),
            Mailbox::Address(a) => self.now.to.push(a.to_string()),
            Mailbox::Postmaster => self.now.to.push("postmaster".into()),
        }
        Answer::Yes
    }
    async fn chunk(&mut self, bytes: Vec<u8>) -> Answer {
        self.now.body.extend_from_slice(&bytes);
        Answer::Yes
    }
    async fn end(&mut self) -> Answer {
        let next = Got { from: None, to: vec![], body: vec![], ..self.now.clone() };
        self.store.lock().unwrap().push(std::mem::replace(&mut self.now, next));
        Answer::Yes
    }
    async fn reset(&mut self) {
        self.now = Got { from: None, to: vec![], body: vec![], ..self.now.clone() };
    }
}

/// A certificate for `name`, and the roots that trust it.
fn certificate(name: &str) -> (Arc<ServerConfig>, RootCertStore) {
    let c = rcgen::generate_simple_self_signed(vec![name.to_string()]).unwrap();
    let mut roots = RootCertStore::empty();
    roots.add(c.cert.der().clone()).unwrap();
    let provider = Arc::new(tokio_rustls::rustls::crypto::ring::default_provider());
    let config = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![c.cert.der().clone()], c.signing_key.serialize_der().try_into().unwrap())
        .unwrap();
    (Arc::new(config), roots)
}

async fn server(kind: Kind, tls: Tls) -> (SocketAddr, Store) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let store = Store::default();
    let kept = store.clone();
    tokio::spawn(async move {
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            let (tls, store) = (tls.clone(), kept.clone());
            tokio::spawn(async move {
                let config = Config { hostname: "mx.b.test".into(), kind, max_size: 2_000_000, max_recipients: 100, starttls: false };
                let timeouts = Timeouts { idle: Duration::from_secs(2), ..Timeouts::default() };
                let _ = serve(stream, tls, config, timeouts, &mut Keep::new(store)).await;
            });
        }
    });
    (addr, store)
}

fn addr(s: &str) -> Address {
    Address::parse(s).unwrap()
}

fn host(name: &str, at: SocketAddr) -> Host {
    Host { name: name.into(), addrs: vec![at] }
}

/// Says `text` (after the greeting), closes its side, and returns everything the server said.
async fn say(at: SocketAddr, text: &[u8]) -> String {
    let mut s = TcpStream::connect(at).await.unwrap();
    s.write_all(text).await.unwrap();
    let _ = s.shutdown().await;
    let mut out = Vec::new();
    let _ = s.read_to_end(&mut out).await;
    String::from_utf8(out).unwrap()
}

/// The codes of the replies (each reply's last line).
fn codes(said: &str) -> Vec<u16> {
    said.lines().filter(|l| l.as_bytes().get(3) == Some(&b' ')).map(|l| l[..3].parse().unwrap()).collect()
}

#[tokio::test]
async fn a_message_arrives_as_it_was_sent_over_whatever_tls_there_is() {
    let (config, _) = certificate("wrong.name");
    let message: Vec<u8> = (0..40_000).flat_map(|i| format!(".line {i}\r\n.\r\n").into_bytes()).collect();
    let envelope = Envelope::new(Some(addr("ann@a.test")), vec![addr("bob@b.test"), addr("no@b.test"), addr("\"c d\"@b.test")], &message);
    let client = Client::new("mail.a.test");
    for tls in [Tls::Starttls(config), Tls::None] {
        let with_tls = matches!(tls, Tls::Starttls(_));
        let (at, store) = server(Kind::Relay, tls).await;
        let sent = deliver(&client, &[host("mx.b.test", at)], None, &envelope, &[&message[..100], &message[100..]]).await;
        assert_eq!(sent.iter().map(|s| s.reply.code).collect::<Vec<_>>(), [250, 550, 250]);
        let got = store.lock().unwrap().clone();
        assert_eq!(got.len(), 1);
        assert_eq!((got[0].from.as_deref(), got[0].tls), (Some("ann@a.test"), with_tls), "the certificate's name is wrong, and TLS is used all the same");
        assert_eq!(got[0].to, ["bob@b.test", "\"c d\"@b.test"]);
        assert!(got[0].body == message);
    }
}

#[tokio::test]
async fn a_policy_is_enforced_and_other_servers_are_tried() {
    let (config, roots) = certificate("mx.b.test");
    let (good, store) = server(Kind::Relay, Tls::Starttls(config.clone())).await;
    let (plain, plain_store) = server(Kind::Relay, Tls::None).await;
    let nobody = TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap();
    let policy = Policy::parse("version: STSv1\nmode: enforce\nmx: *.b.test\nmax_age: 1").unwrap();
    let envelope = Envelope::new(None, vec![addr("bob@b.test")], b"x\r\n");
    let trusting = Client::trusting("mail.a.test", roots);
    let hosts = [host("mx.evil.test", plain), host("mx.b.test", nobody), host("mx2.b.test", plain), host("mx3.b.test", good), host("mx.b.test", good)];
    let sent = deliver(&trusting, &hosts, Some(&policy), &envelope, &[b"x\r\n"]).await;
    assert_eq!((sent[0].reply.code, sent[0].server.as_deref()), (250, Some("mx.b.test")));
    assert!(plain_store.lock().unwrap().is_empty() && store.lock().unwrap()[0].tls);
    // A client that doesn't trust the certificate keeps the message for later.
    let sent = deliver(&Client::new("mail.a.test"), &hosts, Some(&policy), &envelope, &[b"x\r\n"]).await;
    assert!(!sent[0].reply.is_ok() && !sent[0].reply.is_permanent(), "{sent:?}");
    // With no policy, the first that answers will do.
    let sent = deliver(&trusting, &hosts[1..], None, &envelope, &[b"x\r\n"]).await;
    assert_eq!(sent[0].server.as_deref(), Some("mx2.b.test"));
}

#[tokio::test]
async fn relays_with_a_login_over_either_kind_of_tls() {
    let (config, roots) = certificate("relay.test");
    let client = Client::trusting("app.test", roots);
    let envelope = Envelope::new(Some(addr("shop@a.test")), vec![addr("bob@c.test")], b"Subject: x\r\n\r\ny\r\n");
    let login = |p: &str| Some(Login { username: "shop".into(), password: p.into() });
    for (tls, security) in [(Tls::Implicit(config.clone()), Security::Tls), (Tls::Starttls(config.clone()), Security::Starttls)] {
        let (at, store) = server(Kind::Submission, tls).await;
        let go = async |host: Host, l| relay(&client, &host, security, l, &envelope, &[b"Subject: x\r\n\r\ny\r\n"]).await.remove(0).reply;
        assert_eq!(go(host("relay.test", at), login("pw")).await.code, 250);
        assert_eq!(store.lock().unwrap()[0].user.as_deref(), Some("shop"));
        assert_eq!(go(host("relay.test", at), login("no")).await.code, 535);
        assert_eq!(go(host("relay.test", at), None).await.code, 530, "must log in");
        assert_eq!(go(host("other.test", at), login("pw")).await.code, 451, "the certificate isn't its");
    }
}

/// None of these gets a second message in, however the first is ended.
#[tokio::test]
async fn smuggled_messages_are_refused() {
    let (at, store) = server(Kind::Relay, Tls::None).await;
    for end in ["\n.\n", "\n.\r\n", "\r.\r", "\r\n.\n", "\r.\r\n", "\r\n.\r"] {
        let said = say(at, format!("EHLO x\r\nMAIL FROM:<a@a.test>\r\nRCPT TO:<b@b.test>\r\nDATA\r\nhello{end}MAIL FROM:<evil@a.test>\r\nRCPT TO:<b@b.test>\r\nDATA\r\nsmuggled\r\n.\r\nQUIT\r\n").as_bytes()).await;
        assert_eq!(codes(&said), [220, 250, 250, 250, 354, 554, 221], "{end:?}: {said}");
    }
    let chunk = "a\nb\r\n";
    let said = say(at, format!("EHLO x\r\nMAIL FROM:<a@a.test>\r\nRCPT TO:<b@b.test>\r\nBDAT {} LAST\r\n{chunk}QUIT\r\n", chunk.len()).as_bytes()).await;
    assert_eq!(codes(&said), [220, 250, 250, 250, 554, 221], "{said}");
    assert!(store.lock().unwrap().is_empty());
}

#[tokio::test]
async fn chunks_and_pipelining() {
    let (at, store) = server(Kind::Relay, Tls::None).await;
    let said = say(at, b"EHLO x\r\nMAIL FROM:<a@a.test> BODY=8BITMIME\r\nRCPT TO:<b@b.test>\r\nBDAT 6\r\nMAIL\r\nBDAT 5 LAST\r\n.\r\n\r\nMAIL FROM:<a@a.test>\r\nRCPT TO:<Postmaster>\r\nBDAT 3\r\nx\r\nBDAT 0 LAST\r\nQUIT\r\n").await;
    assert_eq!(codes(&said), [220, 250, 250, 250, 250, 250, 250, 250, 250, 250, 221], "{said}");
    let got = store.lock().unwrap().clone();
    assert_eq!((got[0].body.as_slice(), got[1].body.as_slice()), (&b"MAIL\r\n.\r\n\r\n"[..], &b"x\r\n"[..]));
    assert_eq!(got[1].to, ["postmaster"]);
    // A chunk nobody asked for isn't read as commands.
    let said = say(at, b"EHLO x\r\nBDAT 6 LAST\r\nQUIT\r\nNOOP\r\nQUIT\r\n").await;
    assert_eq!(codes(&said), [220, 250, 503, 250, 221], "{said}");
}

#[tokio::test]
async fn the_order_of_things_is_kept() {
    let (at, store) = server(Kind::Relay, Tls::None).await;
    for (text, want) in [
        ("MAIL FROM:<a@a.test>\r\n", 503),
        ("EHLO x\r\nRCPT TO:<b@b.test>\r\n", 503),
        ("EHLO x\r\nDATA\r\n", 503),
        ("EHLO x\r\nMAIL FROM:<a@a.test>\r\nDATA\r\n", 554),
        ("EHLO x\r\nMAIL FROM:<a@a.test>\r\nMAIL FROM:<a@a.test>\r\n", 503),
        ("EHLO x\r\nMAIL FROM:<a@a.test> SIZE=3000000\r\n", 552),
        ("EHLO x\r\nMAIL FROM:<\u{e9}@a.test>\r\n", 553),
        ("EHLO x\r\nMAIL FROM:<a@a.test>\r\nRSET\r\nRCPT TO:<b@b.test>\r\n", 503),
        ("EHLO x\r\nMAIL FROM:<a@a.test>\r\nEHLO x\r\nRCPT TO:<b@b.test>\r\n", 503),
        ("EHLO x\r\nSTARTTLS\r\n", 502),
        ("EHLO x\r\nAUTH PLAIN AGEAcHc=\r\n", 502),
        ("EHLO x\nMAIL\r\n", 501),
        ("WHAT\r\n", 500),
    ] {
        let said = say(at, text.as_bytes()).await;
        assert_eq!(codes(&said).last(), Some(&want), "{text}: {said}");
    }
    // Too much, too many errors, too many guesses, and too slow.
    let big = format!("EHLO x\r\nMAIL FROM:<a@a.test>\r\nRCPT TO:<b@b.test>\r\nDATA\r\n{}.\r\nNOOP\r\n", "0123456789abcde\r\n".repeat(130_000));
    assert_eq!(codes(&say(at, big.as_bytes()).await)[5..], [552, 250]);
    assert_eq!(codes(&say(at, "X\r\n".repeat(30).as_bytes()).await).last(), Some(&421));
    let guesses = format!("EHLO x\r\nMAIL FROM:<a@a.test>\r\n{}", "RCPT TO:<no@b.test>\r\n".repeat(50));
    assert_eq!(codes(&say(at, guesses.as_bytes()).await).iter().filter(|c| **c == 550).count(), 20);
    let mut slow = TcpStream::connect(at).await.unwrap();
    let mut said = String::new();
    slow.read_to_string(&mut said).await.unwrap();
    assert_eq!(codes(&said), [220, 421]);
    assert!(store.lock().unwrap().is_empty());
}

/// What's sent in plain text with STARTTLS is never acted on, and nobody logs in without TLS.
#[tokio::test]
async fn nothing_crosses_from_plain_text_into_tls() {
    let (config, roots) = certificate("mx.b.test");
    let (at, store) = server(Kind::Submission, Tls::Starttls(config)).await;
    let said = say(at, b"EHLO x\r\nAUTH PLAIN AGEAcHc=\r\nMAIL FROM:<a@a.test>\r\n").await;
    assert_eq!(codes(&said), [220, 250, 538, 530]);
    assert!(said.contains("STARTTLS") && !said.contains("AUTH"), "{said}");

    let mut s = TcpStream::connect(at).await.unwrap();
    let mut buf = vec![0u8; 4096];
    let mut read = async |s: &mut TcpStream| {
        let n = s.read(&mut buf).await.unwrap();
        String::from_utf8_lossy(&buf[..n]).into_owned()
    };
    read(&mut s).await;
    s.write_all(b"EHLO x\r\n").await.unwrap();
    read(&mut s).await;
    s.write_all(b"STARTTLS\r\nEHLO evil\r\nAUTH PLAIN AGEAcHc=\r\n").await.unwrap();
    assert_eq!(read(&mut s).await, "220 2.0.0 Go ahead\r\n", "and no more");
    let client = tokio_rustls::rustls::ClientConfig::builder_with_provider(Arc::new(tokio_rustls::rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    let mut tls = tokio_rustls::TlsConnector::from(Arc::new(client)).connect("mx.b.test".try_into().unwrap(), s).await.unwrap();
    tls.write_all(b"MAIL FROM:<a@a.test>\r\nQUIT\r\n").await.unwrap();
    let mut said = String::new();
    let _ = tls.read_to_string(&mut said).await;
    assert_eq!(codes(&said), [503, 221], "the planted EHLO and login did nothing: {said}");
    assert!(store.lock().unwrap().is_empty());
}

/// Random commands, whole and in pieces: the server never panics, and takes nothing.
#[tokio::test]
async fn nonsense() {
    use haplak_smtp::core::server::{Action, Session};
    let words: [&[u8]; 22] = [
        b"EHLO x", b"MAIL FROM:<a@b.c>", b"RCPT TO:<a@b.c>", b"DATA", b"BDAT 5", b"BDAT 0 LAST", b"BDAT 99999999999999999999", b".", b"RSET", b"AUTH PLAIN", b"AUTH LOGIN", b"AGEAYg==", b"STARTTLS",
        b"\r\n", b"\r\n", b"\r\n", b"\n", b"\r", b"\xff\x00", b"<", b" ", b"RCPT TO:<postmaster>",
    ];
    let mut x = 88_172_645_463_325_252u64;
    let mut random = move || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    for round in 0..3000 {
        let kind = if round % 2 == 0 { Kind::Relay } else { Kind::Submission };
        let config = Config { hostname: "x".into(), kind, max_size: 100, max_recipients: 2, starttls: round % 3 == 0 };
        let mut s = Session::new(config, round % 5 == 0);
        let mut pieces = 0;
        loop {
            match s.next() {
                Action::Read if pieces == 60 => break,
                Action::Read => {
                    pieces += 1;
                    let w = words[random() as usize % words.len()];
                    s.receive(w);
                }
                Action::Ask(_) => s.answer(if random() % 4 == 0 { Answer::Say(Reply::try_later("no")) } else { Answer::Yes }),
                Action::StartTls => s.tls_started(),
                Action::Send(b) => assert!(b.ends_with(b"\r\n")),
                Action::Close => break,
            }
        }
    }
}
