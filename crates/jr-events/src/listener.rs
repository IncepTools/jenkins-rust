//! Connection limits of the webhook port, which faces the internet.
//!
//! `axum::serve` sets no timeout for a request's headers and accepts any number of connections.
//! A sender that opens connections and sends a request slowly, or not at all, would keep them
//! open for ever: enough of them exhaust the process's file descriptors, and then every
//! webhook, every storage write and the gRPC port fail. [`WebhookListener`] bounds both:
//!
//! - at most `max_connections` are open; further ones wait in the kernel's listen backlog;
//! - a connection can be read from for `max_read_time` after it was accepted. A request's
//!   headers and body must arrive within it; afterwards the next read fails and the
//!   connection closes (a response being written is not cut off). Providers send one webhook
//!   per connection, well within the default.

use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::Sleep;

/// Limits of [`WebhookListener`]. Zero values are raised to the smallest useful value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConnectionLimits {
    /// Most connections open at once.
    pub max_connections: usize,
    /// How long after it was accepted a connection can still be read from.
    pub max_read_time: Duration,
}

impl Default for ConnectionLimits {
    fn default() -> Self {
        Self {
            max_connections: 1024,
            max_read_time: Duration::from_secs(60),
        }
    }
}

impl ConnectionLimits {
    fn normalised(mut self) -> Self {
        self.max_connections = self.max_connections.max(1);
        self.max_read_time = self.max_read_time.max(Duration::from_millis(1));
        self
    }
}

/// A TCP listener for the webhook port that applies [`ConnectionLimits`]. Serve it with
/// `axum::serve`.
#[derive(Debug)]
pub struct WebhookListener {
    listener: TcpListener,
    permits: Arc<Semaphore>,
    max_read_time: Duration,
}

impl WebhookListener {
    /// Wraps `listener`.
    pub fn new(listener: TcpListener, limits: ConnectionLimits) -> Self {
        let limits = limits.normalised();
        Self {
            listener,
            permits: Arc::new(Semaphore::new(limits.max_connections)),
            max_read_time: limits.max_read_time,
        }
    }
}

impl axum::serve::Listener for WebhookListener {
    type Io = LimitedStream;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        // The semaphore is never closed, so this always gets a permit.
        let permit = Arc::clone(&self.permits).acquire_owned().await.ok();
        let (stream, addr) = axum::serve::Listener::accept(&mut self.listener).await;
        let io = LimitedStream {
            inner: stream,
            deadline: Box::pin(tokio::time::sleep(self.max_read_time)),
            _permit: permit,
        };
        (io, addr)
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        self.listener.local_addr()
    }
}

/// One accepted webhook connection: holds a connection slot until it is dropped, and refuses
/// reads after its deadline.
#[derive(Debug)]
pub struct LimitedStream {
    inner: TcpStream,
    deadline: Pin<Box<Sleep>>,
    _permit: Option<OwnedSemaphorePermit>,
}

impl AsyncRead for LimitedStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = &mut *self;
        if this.deadline.as_mut().poll(cx).is_ready() {
            return Poll::Ready(Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "webhook connection read time exceeded",
            )));
        }
        Pin::new(&mut this.inner).poll_read(cx, buf)
    }
}

impl AsyncWrite for LimitedStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write_vectored(cx, bufs)
    }

    fn is_write_vectored(&self) -> bool {
        self.inner.is_write_vectored()
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_limits_are_raised() {
        let l = ConnectionLimits {
            max_connections: 0,
            max_read_time: Duration::ZERO,
        }
        .normalised();
        assert_eq!(l.max_connections, 1);
        assert_eq!(l.max_read_time, Duration::from_millis(1));
        assert_eq!(ConnectionLimits::default().max_connections, 1024);
    }
}
