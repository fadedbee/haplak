//! Copying both ways between two connections, until either closes or neither says anything for
//! too long.

use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::task::{Context, Poll, ready};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;
use tokio::time::Instant;

/// A stream that notes when bytes last went either way.
struct Noting<'a> {
    stream: &'a mut TcpStream,
    since: Instant,
    /// In milliseconds after `since`.
    last: &'a AtomicU64,
}

impl Noting<'_> {
    fn note(&self, bytes: usize) {
        if bytes > 0 {
            self.last.store(self.since.elapsed().as_millis() as u64, Ordering::Relaxed);
        }
    }
}

impl AsyncRead for Noting<'_> {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        ready!(Pin::new(&mut *self.stream).poll_read(cx, buf))?;
        self.note(buf.filled().len() - before);
        Poll::Ready(Ok(()))
    }
}

impl AsyncWrite for Noting<'_> {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, bytes: &[u8]) -> Poll<io::Result<usize>> {
        let n = ready!(Pin::new(&mut *self.stream).poll_write(cx, bytes))?;
        self.note(n);
        Poll::Ready(Ok(n))
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut *self.stream).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut *self.stream).poll_shutdown(cx)
    }
}

/// Copies between `a` and `b` until both have closed, or no byte has gone either way for `idle`.
pub(crate) async fn copy(a: &mut TcpStream, b: &mut TcpStream, idle: Duration) -> io::Result<()> {
    let (since, last) = (Instant::now(), AtomicU64::new(0));
    let (mut a, mut b) = (Noting { stream: a, since, last: &last }, Noting { stream: b, since, last: &last });
    let quiet = async {
        loop {
            let until = since + Duration::from_millis(last.load(Ordering::Relaxed)) + idle;
            if Instant::now() >= until {
                return;
            }
            tokio::time::sleep_until(until).await;
        }
    };
    tokio::select! {
        copied = tokio::io::copy_bidirectional(&mut a, &mut b) => copied.map(drop),
        () = quiet => Ok(()),
    }
}
