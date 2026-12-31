use std::io::{self, ErrorKind};
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll};

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;
use tokio::sync::oneshot;

use super::overheard::Overheard;

/// A connection that ends when the other half of `open` is dropped, whatever the code that uses
/// it is waiting for. Old devices allow few logins at once, so none may be left behind.
///
/// It also passes a copy of what the device sends to [`Overheard`].
pub(super) struct Tied {
    stream: TcpStream,
    open: oneshot::Receiver<()>,
    ended: bool,
    overheard: Arc<Mutex<Overheard>>,
}

impl Tied {
    pub(super) fn new(
        stream: TcpStream,
        overheard: Arc<Mutex<Overheard>>,
    ) -> (Self, oneshot::Sender<()>) {
        let (keep_open, open) = oneshot::channel();
        let tied = Self {
            stream,
            open,
            ended: false,
            overheard,
        };
        (tied, keep_open)
    }

    fn poll_ended(&mut self, cx: &mut Context<'_>) -> bool {
        self.ended = self.ended || Pin::new(&mut self.open).poll(cx).is_ready();
        self.ended
    }
}

impl AsyncRead for Tied {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if self.poll_ended(cx) {
            return Poll::Ready(Err(ErrorKind::ConnectionAborted.into()));
        }
        let before = buffer.filled().len();
        let poll = Pin::new(&mut self.stream).poll_read(cx, buffer);
        // Nobody holds this lock for longer than it takes to read a few packets.
        let mut overheard = (self.overheard.lock()).unwrap_or_else(PoisonError::into_inner);
        overheard.hear(&buffer.filled()[before..]);
        drop(overheard);
        poll
    }
}

impl AsyncWrite for Tied {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        if self.poll_ended(cx) {
            return Poll::Ready(Err(ErrorKind::ConnectionAborted.into()));
        }
        Pin::new(&mut self.stream).poll_write(cx, bytes)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}
