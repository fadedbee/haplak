//! Sending a message: to a domain's own servers ([`deliver`]), or through a relay
//! ([`relay`]).

use crate::pure::client::{Action, Config, Session, Tls};
pub use crate::pure::client::{Envelope, Outcome, To};
use crate::pure::data::DataEncoder;
use crate::pure::mta_sts::{Mode, Policy};
use crate::pure::reply::Reply;
pub use crate::pure::server::Credentials;
use crate::stream::Stream;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpSocket, TcpStream};
use tokio::time::timeout;
use tokio_rustls::rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use tokio_rustls::rustls::crypto::{CryptoProvider, verify_tls12_signature, verify_tls13_signature};
use tokio_rustls::rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use tokio_rustls::rustls::{self, ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme};

/// A server to try, and where it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Host {
    pub name: String,
    pub addrs: Vec<SocketAddr>,
}

/// What became of the message for a recipient, and who said so (`None`: no server did).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sent {
    pub reply: Reply,
    pub server: Option<String>,
}

/// How a relay's connection is secured.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Security {
    Starttls,
    /// TLS from the first byte.
    Tls,
    /// Neither: only for a server on this host, or in tests.
    None,
}

/// How this host sends. Made once, and used for every message.
#[derive(Clone)]
pub struct Client {
    /// This host's name, which its address's PTR record should give too.
    pub hostname: String,
    /// The address to send from [the system's choice].
    pub from_ip: Option<IpAddr>,
    pub connect_timeout: Duration,
    /// For each reply but the last.
    pub reply_timeout: Duration,
    /// For the reply to the whole message, which a server may take its time over.
    pub end_timeout: Duration,
    checked: Arc<ClientConfig>,
    unchecked: Arc<ClientConfig>,
}

impl Client {
    pub fn new(hostname: &str) -> Client {
        Client::trusting(hostname, RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() })
    }

    /// As [`new`](Client::new), checking certificates against `roots`.
    pub fn trusting(hostname: &str, roots: RootCertStore) -> Client {
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let builder = || ClientConfig::builder_with_provider(provider.clone()).with_safe_default_protocol_versions().expect("the ring provider supports the default versions");
        Client {
            hostname: hostname.into(),
            from_ip: None,
            connect_timeout: Duration::from_secs(30),
            reply_timeout: Duration::from_secs(120),
            end_timeout: Duration::from_secs(600),
            checked: Arc::new(builder().with_root_certificates(roots).with_no_client_auth()),
            unchecked: Arc::new(builder().dangerous().with_custom_certificate_verifier(Arc::new(AnyCertificate(provider.clone()))).with_no_client_auth()),
        }
    }
}

/// Sends `message` (its pieces, in order) to a domain's servers, trying each of `hosts` in
/// turn until one takes it or refuses it for good. What became of it for each recipient, in
/// the envelope's order.
///
/// With an MTA-STS policy to enforce, only the servers it names are used, over TLS with good
/// certificates. Without, TLS is used if offered, whatever the certificate, and the message
/// goes in plain text otherwise (RFC 7435): the sender can't know the server should have had
/// one, and refusing would only lose the mail. So without a policy, someone between the two
/// servers can read the message, or change it. For a domain that must have TLS and publishes
/// no policy, make a [`Policy`] with [`Mode::Enforce`] and the names of its servers.
pub async fn deliver(client: &Client, hosts: &[Host], policy: Option<&Policy>, envelope: &Envelope, message: &[&[u8]]) -> Vec<Sent> {
    let enforced = policy.filter(|p| p.mode == Mode::Enforce);
    let mut last = Sent { reply: Reply::new(451, (4, 4, 4), "No mail server could be reached"), server: None };
    for host in hosts {
        if enforced.is_some_and(|p| !p.allows(&host.name)) {
            last = Sent { reply: Reply::new(451, (4, 7, 0), format!("{} isn't a server its domain's MTA-STS policy names", host.name)), server: None };
            continue;
        }
        for addr in &host.addrs {
            let (tls, check) = if enforced.is_some() { (Tls::Required, true) } else { (Tls::IfOffered, false) };
            let config = |tls| Config { hostname: client.hostname.clone(), tls, login: None };
            let mut tried = attempt(client, &host.name, *addr, config(tls), check, envelope, message).await;
            if enforced.is_none() && matches!(tried, Err(Failed::Tls(_))) {
                tried = attempt(client, &host.name, *addr, config(Tls::Never), false, envelope, message).await;
            }
            match tried {
                Ok(sent) => return sent,
                Err(Failed::Tls(s) | Failed::Elsewhere(s)) => last = s,
            }
        }
    }
    vec![last; envelope.to.len()]
}

/// Sends `message` through a relay, checking its certificate, and logging in if asked to.
pub async fn relay(client: &Client, host: &Host, security: Security, login: Option<Credentials>, envelope: &Envelope, message: &[&[u8]]) -> Vec<Sent> {
    let tls = match security {
        Security::Starttls => Tls::Required,
        Security::Tls => Tls::Already,
        Security::None => Tls::Never,
    };
    let mut last = Sent { reply: Reply::new(451, (4, 4, 4), format!("{} has no address", host.name)), server: None };
    for addr in &host.addrs {
        let config = Config { hostname: client.hostname.clone(), tls, login: login.clone() };
        match attempt(client, &host.name, *addr, config, true, envelope, message).await {
            Ok(sent) => return sent,
            Err(Failed::Tls(s) | Failed::Elsewhere(s)) => last = s,
        }
    }
    vec![last; envelope.to.len()]
}

/// Why one address didn't do, for another to be tried.
enum Failed {
    /// The handshake failed.
    Tls(Sent),
    Elsewhere(Sent),
}

async fn attempt(client: &Client, name: &str, addr: SocketAddr, config: Config, check: bool, envelope: &Envelope, message: &[&[u8]]) -> Result<Vec<Sent>, Failed> {
    let trouble = |what: String, server: bool| Sent { reply: Reply::new(451, (4, 4, 2), format!("{name} ({}): {what}", addr.ip())), server: server.then(|| name.to_string()) };
    let tcp = match timeout(client.connect_timeout, connect(addr, client.from_ip)).await {
        Ok(Ok(tcp)) => tcp,
        Ok(Err(e)) => return Err(Failed::Elsewhere(trouble(format!("connecting: {e}"), false))),
        Err(_) => return Err(Failed::Elsewhere(trouble("connecting timed out".into(), false))),
    };
    let mut stream = Stream::Plain(tcp);
    let tls_config = if check { client.checked.clone() } else { client.unchecked.clone() };
    let handshake = async |stream: &mut Stream<TcpStream>| {
        let server = ServerName::try_from(name.to_string()).map_err(io::Error::other)?;
        timeout(client.connect_timeout, stream.connect(tls_config.clone(), server)).await.map_err(|_| io::Error::from(io::ErrorKind::TimedOut))?
    };
    if config.tls == Tls::Already
        && let Err(e) = handshake(&mut stream).await
    {
        return Err(Failed::Tls(trouble(format!("TLS: {e}"), false)));
    }
    let mut session = Session::new(config, envelope.clone());
    let mut buf = vec![0u8; 16 * 1024];
    loop {
        let done = match session.next() {
            Action::Send(bytes) => write(&mut stream, &bytes, client.reply_timeout).await,
            Action::Read => {
                let wait = if session.in_doubt() { client.end_timeout } else { client.reply_timeout };
                match timeout(wait, stream.read(&mut buf)).await {
                    Ok(Ok(0)) => Err(io::Error::other("the server hung up")),
                    Ok(Ok(n)) => {
                        session.receive(&buf[..n]);
                        Ok(())
                    }
                    Ok(Err(e)) => Err(e),
                    Err(_) => Err(io::Error::other("the server didn't answer")),
                }
            }
            Action::StartTls => match handshake(&mut stream).await {
                Ok(()) => {
                    session.tls_started();
                    Ok(())
                }
                Err(e) => return Err(Failed::Tls(trouble(format!("TLS: {e}"), false))),
            },
            Action::SendMessage => {
                let sent = send_message(&mut stream, message, client.reply_timeout).await;
                session.message_sent();
                sent
            }
            Action::Done(outcome) => {
                let _ = timeout(Duration::from_secs(5), stream.shutdown()).await;
                let replies = outcome.replies(envelope.to.len());
                let sent: Vec<Sent> = replies.into_iter().map(|reply| Sent { reply, server: Some(name.to_string()) }).collect();
                // Busy, or without the TLS it must have: another may do.
                return match outcome {
                    Outcome::Refused(r) if !r.is_permanent() => Err(Failed::Elsewhere(sent[0].clone())),
                    Outcome::NoTls => Err(Failed::Elsewhere(sent[0].clone())),
                    _ => Ok(sent),
                };
            }
        };
        if let Err(e) = done {
            let lost = trouble(format!("the connection failed: {e}"), true);
            // Once it's being sent, another server could be given it twice: it waits instead.
            let decided = session.decided();
            return if session.in_doubt() || decided.iter().any(Option::is_some) {
                Ok(decided.into_iter().map(|d| d.map_or_else(|| lost.clone(), |reply| Sent { reply, server: Some(name.to_string()) })).collect())
            } else {
                Err(Failed::Elsewhere(lost))
            };
        }
    }
}

async fn connect(addr: SocketAddr, from: Option<IpAddr>) -> io::Result<TcpStream> {
    let socket = if addr.is_ipv4() { TcpSocket::new_v4()? } else { TcpSocket::new_v6()? };
    if let Some(ip) = from.filter(|ip| ip.is_ipv4() == addr.is_ipv4()) {
        socket.bind(SocketAddr::new(ip, 0))?;
    }
    let tcp = socket.connect(addr).await?;
    tcp.set_nodelay(true)?;
    Ok(tcp)
}

async fn write(stream: &mut Stream<TcpStream>, bytes: &[u8], wait: Duration) -> io::Result<()> {
    timeout(wait, async {
        stream.write_all(bytes).await?;
        stream.flush().await
    })
    .await
    .map_err(|_| io::Error::other("the server stopped reading"))?
}

async fn send_message(stream: &mut Stream<TcpStream>, message: &[&[u8]], wait: Duration) -> io::Result<()> {
    let mut encoder = DataEncoder::default();
    let mut out = Vec::new();
    for piece in message.iter().flat_map(|p| p.chunks(64 * 1024)) {
        encoder.encode(piece, &mut out);
        write(stream, &out, wait).await?;
        out.clear();
    }
    encoder.finish(&mut out);
    write(stream, &out, wait).await
}

/// Takes any certificate: for TLS that keeps out only those who listen, which is all a
/// sender can ask of a server whose domain has no policy.
#[derive(Debug)]
struct AnyCertificate(Arc<CryptoProvider>);

impl ServerCertVerifier for AnyCertificate {
    fn verify_server_cert(&self, _: &CertificateDer<'_>, _: &[CertificateDer<'_>], _: &ServerName<'_>, _: &[u8], _: UnixTime) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }

    fn verify_tls13_signature(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}
