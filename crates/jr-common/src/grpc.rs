//! Socket settings every gRPC server of a `jr-` service needs.
//!
//! **Why this exists.** tonic's `Server::builder().tcp_nodelay(true)` only applies when tonic
//! binds the address itself (`serve`, `serve_with_shutdown`). With
//! `serve_with_incoming_shutdown`, which every service uses so it can bind first and report the
//! address, tonic ignores the setting (its documentation says so) and the accepted sockets keep
//! Nagle's algorithm on. A unary answer is then written as more than one small TCP write
//! (headers, data, trailers). Nagle holds the last one back until the client acknowledges the
//! previous segment, and Linux delays that acknowledgement by up to 40 ms. In the 2026-12-20
//! stock-versus-migrated comparison this was the constant ~45 ms p99 step on console reads
//! served by `jr-logd`.
//!
//! [`grpc_incoming`] wraps a bound listener so that every accepted connection has
//! `TCP_NODELAY` set. Pass it to `serve_with_incoming_shutdown` instead of a bare
//! `TcpListenerStream`.

use tokio::net::TcpListener;
use tonic::transport::server::TcpIncoming;

/// Wraps a bound gRPC listener so every accepted connection has `TCP_NODELAY` set (Nagle off).
///
/// Use it with `serve_with_incoming_shutdown`. tonic's own `tcp_nodelay(true)` builder option has
/// no effect on that path; see the [module documentation](self).
///
/// Setting the option is best effort: if the operating system refuses it for one connection,
/// tonic logs that and still serves the connection (slower, never dropped).
#[must_use]
pub fn grpc_incoming(listener: TcpListener) -> TcpIncoming {
    TcpIncoming::from(listener).with_nodelay(Some(true))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use tokio_stream::StreamExt;
    use tokio_stream::wrappers::TcpListenerStream;

    async fn bound() -> (TcpListener, std::net::SocketAddr) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        (listener, addr)
    }

    /// Regression test for the ~45 ms p99 console-read step: accepted gRPC connections must have
    /// Nagle off.
    #[tokio::test]
    async fn accepted_connections_have_nodelay() {
        let (listener, addr) = bound().await;
        let mut incoming = grpc_incoming(listener);
        let _client = tokio::net::TcpStream::connect(addr).await.unwrap();
        let accepted = incoming.next().await.unwrap().unwrap();
        assert!(accepted.nodelay().unwrap(), "TCP_NODELAY must be set");
    }

    /// Documents the cause: a bare listener stream (what the services used before) accepts
    /// connections with Nagle on, whatever the tonic builder says.
    #[tokio::test]
    async fn bare_listener_stream_leaves_nagle_on() {
        let (listener, addr) = bound().await;
        let mut incoming = TcpListenerStream::new(listener);
        let _client = tokio::net::TcpStream::connect(addr).await.unwrap();
        let accepted = incoming.next().await.unwrap().unwrap();
        assert!(!accepted.nodelay().unwrap());
    }
}
