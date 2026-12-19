//! Serving SMTP connections: [`serve`] runs a [`Session`] over a stream, asking a
//! [`Handler`] what it thinks of each sender, recipient and message.

pub use crate::core::server::{Answer, Config, Credentials, Kind, Mailbox, Notify, Recipient, Return, Sender};
use crate::core::server::{Action, Ask, Session};
use crate::stream::Stream;
use std::future::{Future, ready};
use std::io;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::time::timeout;
use tokio_rustls::rustls::ServerConfig;

/// What a mail server decides. One handler serves one connection, so it can keep what it
/// learns on the way. Each method may refuse, with any [`Reply`](crate::core::reply::Reply).
pub trait Handler: Send {
    /// A client has connected.
    fn connect(&mut self) -> impl Future<Output = Answer> + Send {
        ready(Answer::Yes)
    }

    /// The client's name for itself, and whether the connection is TLS. Any message begun is
    /// forgotten.
    fn helo(&mut self, name: &str, tls: bool) -> impl Future<Output = Answer> + Send;

    /// Only on a submission port, and only over TLS.
    fn login(&mut self, credentials: Credentials) -> impl Future<Output = Answer> + Send;

    fn mail(&mut self, sender: Sender) -> impl Future<Output = Answer> + Send;

    fn rcpt(&mut self, recipient: Recipient) -> impl Future<Output = Answer> + Send;

    /// The message is about to come.
    fn data(&mut self) -> impl Future<Output = Answer> + Send {
        ready(Answer::Yes)
    }

    /// A piece of the message.
    fn chunk(&mut self, bytes: Vec<u8>) -> impl Future<Output = Answer> + Send;

    /// The message has all come. `Yes` takes responsibility for it: it must be safe by then.
    fn end(&mut self) -> impl Future<Output = Answer> + Send;

    /// The message begun is no more: refused, or given up by the client.
    fn reset(&mut self) -> impl Future<Output = ()> + Send;
}

/// How TLS is offered on a port.
#[derive(Clone)]
pub enum Tls {
    /// From the first byte (465).
    Implicit(Arc<ServerConfig>),
    /// After STARTTLS.
    Starttls(Arc<ServerConfig>),
    /// Not at all: only for tests, and development on one machine.
    None,
}

/// How long to wait for a client.
#[derive(Clone, Copy, Debug)]
pub struct Timeouts {
    /// For its next command, or piece of a message (RFC 5321 asks for five minutes).
    pub idle: Duration,
    /// For a handshake.
    pub handshake: Duration,
    /// For the whole connection.
    pub whole: Duration,
}

impl Default for Timeouts {
    fn default() -> Timeouts {
        Timeouts { idle: Duration::from_secs(300), handshake: Duration::from_secs(30), whole: Duration::from_secs(3600) }
    }
}

/// Serves one connection until the client leaves, is sent away, or is too slow.
/// `config.starttls` is set from `tls`.
pub async fn serve<S, H>(stream: S, tls: Tls, mut config: Config, timeouts: Timeouts, handler: &mut H) -> io::Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin + Send,
    H: Handler,
{
    let mut stream = Stream::Plain(stream);
    if let Tls::Implicit(c) = &tls {
        timeout(timeouts.handshake, stream.accept(c.clone())).await??;
    }
    config.starttls = matches!(tls, Tls::Starttls(_));
    let mut session = Session::new(config, stream.is_tls());
    let served = timeout(timeouts.whole, run(&mut stream, &tls, &mut session, timeouts, handler)).await;
    handler.reset().await;
    match served {
        Ok(Ok(Ended::Left)) => Ok(()),
        Ok(Ok(Ended::TooSlow)) | Err(_) => {
            let _ = timeout(Duration::from_secs(5), stream.write_all(&Session::goodbye("Too slow"))).await;
            let _ = timeout(Duration::from_secs(5), stream.shutdown()).await;
            Ok(())
        }
        Ok(Err(e)) => Err(e),
    }
}

enum Ended {
    Left,
    TooSlow,
}

async fn run<S, H>(stream: &mut Stream<S>, tls: &Tls, session: &mut Session, timeouts: Timeouts, handler: &mut H) -> io::Result<Ended>
where
    S: AsyncRead + AsyncWrite + Unpin + Send,
    H: Handler,
{
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        match session.next() {
            Action::Read => match timeout(timeouts.idle, stream.read(&mut buf)).await {
                Err(_) => return Ok(Ended::TooSlow),
                Ok(Ok(0)) => return Ok(Ended::Left),
                Ok(Ok(n)) => session.receive(&buf[..n]),
                Ok(Err(e)) => return Err(e),
            },
            Action::Send(bytes) => match timeout(timeouts.idle, async { stream.write_all(&bytes).await?; stream.flush().await }).await {
                Err(_) => return Ok(Ended::TooSlow),
                Ok(sent) => sent?,
            },
            Action::StartTls => {
                let Tls::Starttls(config) = tls else { return Err(io::Error::other("STARTTLS wasn't offered")) };
                timeout(timeouts.handshake, stream.accept(config.clone())).await??;
                session.tls_started();
            }
            Action::Ask(ask) => {
                let answer = match ask {
                    Ask::Connect => handler.connect().await,
                    Ask::Helo(name) => handler.helo(&name, session.is_tls()).await,
                    Ask::Login(c) => handler.login(c).await,
                    Ask::Mail(s) => handler.mail(s).await,
                    Ask::Rcpt(r) => handler.rcpt(r).await,
                    Ask::Data => handler.data().await,
                    Ask::Chunk(b) => handler.chunk(b).await,
                    Ask::End => handler.end().await,
                    Ask::Reset => {
                        handler.reset().await;
                        Answer::Yes
                    }
                };
                session.answer(answer);
            }
            Action::Close => {
                let _ = timeout(Duration::from_secs(5), stream.shutdown()).await;
                return Ok(Ended::Left);
            }
        }
    }
}
