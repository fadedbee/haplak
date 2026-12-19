//! Against SMTP software we didn't write: swaks as a client, and Postfix as a client, a
//! server and a relay.
//!
//! The swaks test says "skipped", and passes, without swaks. The Postfix one needs Docker
//! (and downloads Postfix into a container), so it runs only when asked for:
//! `cargo test -p haplak-smtp --test interop -- --ignored`.

use haplak_smtp::client::{Client, Credentials as Login, Envelope, Host, Security, deliver, relay};
use haplak_smtp::core::address::Address;
use haplak_smtp::core::reply::Reply;
use haplak_smtp::server::{Answer, Config, Credentials, Handler, Kind, Recipient, Sender, Timeouts, Tls, serve};
use std::net::SocketAddr;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::net::TcpListener;
use tokio_rustls::rustls::{RootCertStore, ServerConfig};

type Store = Arc<Mutex<Vec<(Option<String>, Vec<u8>)>>>;

struct Keep(Store, Option<String>, Vec<u8>);

impl Handler for Keep {
    async fn helo(&mut self, _: &str, _: bool) -> Answer {
        Answer::Yes
    }
    async fn login(&mut self, c: Credentials) -> Answer {
        if (c.username.as_str(), c.password.as_str()) == ("ann", "pass word") { Answer::Yes } else { Answer::Say(Reply::new(535, (5, 7, 8), "No")) }
    }
    async fn mail(&mut self, s: Sender) -> Answer {
        self.1 = s.address.map(|a| a.to_string());
        self.2.clear();
        Answer::Yes
    }
    async fn rcpt(&mut self, _: Recipient) -> Answer {
        Answer::Yes
    }
    async fn chunk(&mut self, b: Vec<u8>) -> Answer {
        self.2.extend(b);
        Answer::Yes
    }
    async fn end(&mut self) -> Answer {
        self.0.lock().unwrap().push((self.1.take(), std::mem::take(&mut self.2)));
        Answer::Yes
    }
    async fn reset(&mut self) {}
}

struct Cert {
    config: Arc<ServerConfig>,
    roots: RootCertStore,
    cert_pem: String,
    key_pem: String,
}

fn certificate(name: &str) -> Cert {
    let c = rcgen::generate_simple_self_signed(vec![name.to_string()]).unwrap();
    let mut roots = RootCertStore::empty();
    roots.add(c.cert.der().clone()).unwrap();
    let config = ServerConfig::builder_with_provider(Arc::new(tokio_rustls::rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![c.cert.der().clone()], c.signing_key.serialize_der().try_into().unwrap())
        .unwrap();
    Cert { config: Arc::new(config), roots, cert_pem: c.cert.pem(), key_pem: c.signing_key.serialize_pem() }
}

async fn server(listen: &str, kind: Kind, tls: Tls) -> (SocketAddr, Store) {
    let listener = TcpListener::bind(listen).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let store = Store::default();
    let kept = store.clone();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let (tls, store) = (tls.clone(), kept.clone());
            tokio::spawn(async move {
                let config = Config { hostname: "mx.b.test".into(), kind, max_size: 10_000_000, max_recipients: 100, starttls: false };
                let _ = serve(stream, tls, config, Timeouts::default(), &mut Keep(store, None, Vec::new())).await;
            });
        }
    });
    (addr, store)
}

async fn run(mut c: Command) -> (bool, String) {
    tokio::task::spawn_blocking(move || {
        let o = c.output().expect("the program runs");
        (o.status.success(), String::from_utf8_lossy(&o.stdout).into_owned() + &String::from_utf8_lossy(&o.stderr))
    })
    .await
    .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn swaks_sends_us_mail_every_way_it_can() {
    if Command::new("swaks").arg("--version").output().is_err() {
        eprintln!("skipped: no swaks");
        return;
    }
    let cert = certificate("mx.b.test");
    let (relay_at, relay_got) = server("127.0.0.1:0", Kind::Relay, Tls::Starttls(cert.config.clone())).await;
    let (tls_at, tls_got) = server("127.0.0.1:0", Kind::Submission, Tls::Implicit(cert.config.clone())).await;
    let (starttls_at, starttls_got) = server("127.0.0.1:0", Kind::Submission, Tls::Starttls(cert.config.clone())).await;
    let go = async |at: SocketAddr, args: &[&str]| {
        let mut c = Command::new("swaks");
        c.args(["--server", "127.0.0.1", "--port", &at.port().to_string(), "--from", "ann@a.test", "--to", "bob@b.test", "--body", ".dots\n.\nand more"]).args(args);
        run(c).await
    };
    let good = ["--auth-user", "ann", "--auth-password", "pass word"];
    for (at, args, works) in [
        (relay_at, vec![], true),
        (relay_at, vec!["--tls"], true),
        (relay_at, vec!["--pipeline"], true),
        (tls_at, [&["--tls-on-connect", "--auth", "PLAIN"][..], &good].concat(), true),
        (tls_at, [&["--tls-on-connect", "--auth", "LOGIN"][..], &good].concat(), true),
        (starttls_at, [&["--tls", "--auth", "PLAIN"][..], &good].concat(), true),
        (starttls_at, [&["--auth", "PLAIN"][..], &good].concat(), false),
        (starttls_at, vec!["--tls", "--auth", "PLAIN", "--auth-user", "ann", "--auth-password", "x"], false),
        (starttls_at, vec!["--tls"], false),
    ] {
        let (ok, said) = go(at, &args).await;
        assert_eq!(ok, works, "{args:?}: {said}");
    }
    assert_eq!((relay_got.lock().unwrap().len(), tls_got.lock().unwrap().len(), starttls_got.lock().unwrap().len()), (3, 2, 1));
    for (from, body) in relay_got.lock().unwrap().iter() {
        assert_eq!(from.as_deref(), Some("ann@a.test"));
        assert!(String::from_utf8_lossy(body).contains("\r\n.dots\r\n.\r\nand more"), "{}", String::from_utf8_lossy(body));
    }
}

/// A Postfix in a container, with port 25 for mail to `postfix.test`, and 465 and 587 for
/// `shop`, who logs in and whose mail goes on to our own server.
struct Postfix {
    id: String,
}

impl Drop for Postfix {
    fn drop(&mut self) {
        let _ = Command::new("docker").args(["rm", "-f", &self.id]).output();
    }
}

impl Postfix {
    async fn exec(&self, script: &str) -> String {
        let mut c = Command::new("docker");
        c.args(["exec", &self.id, "sh", "-c", script]);
        let (ok, said) = run(c).await;
        assert!(ok, "{script}: {said}");
        said
    }

    async fn port(&self, inner: u16) -> SocketAddr {
        let mut c = Command::new("docker");
        c.args(["port", &self.id, &format!("{inner}/tcp")]);
        run(c).await.1.lines().next().unwrap().trim().parse().unwrap()
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Docker, and downloads Postfix into a container"]
async fn postfix_takes_our_mail_relays_it_and_sends_us_its_own() {
    let cert = certificate("postfix.test");
    let ours = certificate("mx.b.test");
    let (at, got) = server("0.0.0.0:0", Kind::Relay, Tls::Starttls(ours.config.clone())).await;
    let mut c = Command::new("docker");
    c.args(["run", "-d", "--rm", "--hostname", "postfix.test", "--add-host", "host.docker.internal:host-gateway"]);
    c.args(["-p", "127.0.0.1::25", "-p", "127.0.0.1::465", "-p", "127.0.0.1::587", "debian:13-slim", "sleep", "900"]);
    let (ok, id) = run(c).await;
    assert!(ok, "{id}");
    let p = Postfix { id: id.trim().to_string() };
    p.exec("apt-get update -qq && DEBIAN_FRONTEND=noninteractive apt-get install -y -qq postfix sasl2-bin libsasl2-modules >/dev/null 2>&1").await;
    p.exec(&format!("cat > /etc/postfix/cert.pem <<'X'\n{}{}X", cert.key_pem, cert.cert_pem)).await;
    let port = at.port();
    p.exec(&format!(
        r#"set -e
postconf -e 'myhostname=postfix.test' 'mydestination=postfix.test' 'inet_interfaces=all' 'mynetworks=127.0.0.0/8' 'smtputf8_enable=yes'
postconf -e 'smtpd_tls_chain_files=/etc/postfix/cert.pem' 'smtpd_tls_security_level=may' 'smtpd_tls_received_header=yes' 'smtp_tls_security_level=encrypt' 'relayhost=[host.docker.internal]:{port}'
postconf -e 'home_mailbox=Maildir/' 'cyrus_sasl_config_path=/etc/postfix/sasl' 'smtp_host_lookup=native' 'maillog_file=/var/log/postfix.log' 'compatibility_level=3.10'
postconf -M '587/inet=587 inet n - n - - smtpd' '465/inet=465 inet n - n - - smtpd' 'smtp/inet=smtp inet n - n - - smtpd'
for s in 587 465; do postconf -P "$s/inet/smtpd_sasl_auth_enable=yes" "$s/inet/smtpd_relay_restrictions=permit_sasl_authenticated,reject" "$s/inet/smtpd_tls_auth_only=yes"; done
postconf -P '465/inet/smtpd_tls_wrappermode=yes'
mkdir -p /etc/postfix/sasl && printf 'pwcheck_method: auxprop\nauxprop_plugin: sasldb\nmech_list: PLAIN LOGIN\n' > /etc/postfix/sasl/smtpd.conf
echo 'a pass' | saslpasswd2 -p -c -u postfix.test shop && chown postfix /etc/sasldb2
useradd -m bob
postfix start"#
    ))
    .await;
    tokio::time::sleep(Duration::from_secs(2)).await;

    let a = |s: &str| Address::parse(s).unwrap();
    let client = Client::trusting("mail.a.test", cert.roots.clone());
    let host = async |port| Host { name: "postfix.test".into(), addrs: vec![p.port(port).await] };

    // To it: a good recipient and a bad one, and awkward bytes.
    let body: Vec<u8> = [&b"From: ann@a.test\r\nSubject: one\r\n\r\n"[..], "..dots é\r\n.\r\n".repeat(20_000).as_bytes()].concat();
    let sent = deliver(&client, &[host(25).await], None, &Envelope::new(Some(a("ann@a.test")), vec![a("bob@postfix.test"), a("absent@postfix.test")], &body), &[&body]).await;
    assert!(sent[0].reply.is_ok() && sent[1].reply.code == 550, "{sent:?}");
    tokio::time::sleep(Duration::from_secs(2)).await;
    let there = p.exec("cat /home/bob/Maildir/new/*").await;
    let lines = |want: &str| there.lines().filter(|l| *l == want).count();
    assert_eq!((lines("..dots é"), lines(".")), (20_000, 20_000));
    assert!(there.contains("(using TLSv1.3"), "STARTTLS was used");

    // Through it, logged in, to our own server, which it reaches with STARTTLS.
    let login = |p: &str| Some(Login { username: "shop@postfix.test".into(), password: p.into() });
    let text = b"From: shop@a.test\r\nSubject: relayed\r\n\r\nhello\r\n";
    let envelope = Envelope::new(Some(a("shop@a.test")), vec![a("bob@b.test")], text);
    for (port, security) in [(465, Security::Tls), (587, Security::Starttls)] {
        let sent = relay(&client, &host(port).await, security, login("a pass"), &envelope, &[text]).await;
        assert!(sent[0].reply.is_ok(), "{port}: {sent:?}");
        let sent = relay(&client, &host(port).await, security, login("wrong"), &envelope, &[text]).await;
        assert_eq!(sent[0].reply.code, 535, "{sent:?}");
    }
    // And from it: its own sendmail.
    p.exec("printf 'Subject: from postfix\\n\\n.one\\n.\\ntwo\\n' | sendmail -i -f bob@postfix.test ann@b.test").await;
    for _ in 0..100 {
        if got.lock().unwrap().len() >= 3 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let got = got.lock().unwrap().clone();
    assert_eq!(got.len(), 3, "{}", p.exec("tail -40 /var/log/postfix.log").await);
    assert_eq!(got.iter().filter(|(f, b)| f.as_deref() == Some("shop@a.test") && b.ends_with(b"\r\nhello\r\n")).count(), 2);
    assert!(got.iter().any(|(f, b)| f.as_deref() == Some("bob@postfix.test") && b.ends_with(b"\r\n\r\n.one\r\n.\r\ntwo\r\n")));
}
