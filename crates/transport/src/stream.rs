//! The bytes to and from a device, whether we reach it directly or through a jump host.

use std::io::{self, ErrorKind};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use russh::ChannelStream;
use russh::client::Msg;
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, ReadBuf, ReadHalf};
use tokio::net::{TcpStream, tcp};

use crate::ssh::Hop;

// There is one for each connection, so its size doesn't matter.
#[allow(clippy::large_enum_variant)]
pub(crate) enum Stream {
    Direct(TcpStream),
    Jumped(Jumped),
}

/// Carried by the connection to a jump host, which stays open at least as long as this.
pub(crate) struct Jumped {
    // The first one is dropped first, which closes it on the jump host.
    channel: ChannelStream<Msg>,
    _hop: Arc<Hop>,
}

impl Jumped {
    pub(crate) fn new(channel: ChannelStream<Msg>, hop: Arc<Hop>) -> Self {
        Self { channel, _hop: hop }
    }
}

/// Calls the same function of whatever carries the bytes.
macro_rules! on_carrier {
    ($stream:expr, $carrier:ident => $do:expr) => {
        match $stream.get_mut() {
            Stream::Direct($carrier) => $do,
            Stream::Jumped($carrier) => $do,
        }
    };
}

impl AsyncRead for Stream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        on_carrier!(self, carrier => Pin::new(carrier).poll_read(cx, buffer))
    }
}

impl AsyncWrite for Stream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        on_carrier!(self, carrier => Pin::new(carrier).poll_write(cx, bytes))
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        on_carrier!(self, carrier => Pin::new(carrier).poll_flush(cx))
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        on_carrier!(self, carrier => Pin::new(carrier).poll_shutdown(cx))
    }
}

/// Reads what is there. Losing the race in `select!` loses nothing.
pub(crate) trait ReadSome {
    fn read_some(&mut self, buffer: &mut [u8]) -> impl Future<Output = io::Result<usize>> + Send;
}

impl ReadSome for tcp::ReadHalf<'_> {
    /// Not `read`: it takes a short read to mean that nothing is left. A read also stops short at
    /// urgent data, and what follows would only appear with the next output.
    async fn read_some(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        loop {
            self.readable().await?;
            match self.try_read(buffer) {
                Err(error) if error.kind() == ErrorKind::WouldBlock => {}
                result => return result,
            }
        }
    }
}

impl ReadSome for ReadHalf<Jumped> {
    async fn read_some(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.read(buffer).await
    }
}

impl AsyncRead for Jumped {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().channel).poll_read(cx, buffer)
    }
}

impl AsyncWrite for Jumped {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().channel).poll_write(cx, bytes)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().channel).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().channel).poll_shutdown(cx)
    }
}
