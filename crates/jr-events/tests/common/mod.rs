//! Helpers shared by the integration tests.

#![allow(
    dead_code,
    unreachable_pub,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::fmt::Write as _;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use bytes::Bytes;
use hmac::{Hmac, Mac};
use jr_events::{IncomingEvent, Normalized, Provider};
use jr_storage::{BlobStore, Key, MemoryStore, StorageError};
use sha2::Sha256;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

/// A memory store that can be switched "down" (every call fails) or "slow" (every call
/// sleeps for a second), to simulate an unreachable or hanging backend.
#[derive(Clone, Default)]
pub struct Flaky {
    pub inner: MemoryStore,
    pub down: Arc<AtomicBool>,
    pub slow: Arc<AtomicBool>,
}

impl Flaky {
    pub fn set_down(&self, down: bool) {
        self.down.store(down, Ordering::Relaxed);
    }

    pub fn set_slow(&self, slow: bool) {
        self.slow.store(slow, Ordering::Relaxed);
    }

    async fn check(&self) -> Result<(), StorageError> {
        if self.slow.load(Ordering::Relaxed) {
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        if self.down.load(Ordering::Relaxed) {
            Err(StorageError::CorruptKey("backend down (test)".into()))
        } else {
            Ok(())
        }
    }
}

impl BlobStore for Flaky {
    async fn put(&self, key: &Key, data: Bytes) -> Result<(), StorageError> {
        self.check().await?;
        self.inner.put(key, data).await
    }
    async fn get(&self, key: &Key) -> Result<Option<Bytes>, StorageError> {
        self.check().await?;
        self.inner.get(key).await
    }
    async fn delete(&self, key: &Key) -> Result<(), StorageError> {
        self.check().await?;
        self.inner.delete(key).await
    }
    async fn list(&self, prefix: &Key) -> Result<Vec<Key>, StorageError> {
        self.check().await?;
        self.inner.list(prefix).await
    }
}

pub const A: &str = "1111111111111111111111111111111111111111";
pub const B: &str = "2222222222222222222222222222222222222222";
pub const C: &str = "3333333333333333333333333333333333333333";

/// A GitHub push payload for `repo` and `git_ref`, from `before` to `after`.
pub fn push_body(repo: &str, git_ref: &str, before: &str, after: &str) -> Vec<u8> {
    serde_json::json!({
        "ref": git_ref, "before": before, "after": after,
        "repository": { "full_name": repo },
    })
    .to_string()
    .into_bytes()
}

/// A verified GitHub push event, as the intake would queue it.
pub fn push(delivery: &str, repo: &str, git_ref: &str, before: &str, after: &str) -> IncomingEvent {
    let payload = push_body(repo, git_ref, before, after);
    IncomingEvent {
        provider: Provider::GitHub,
        event_type: "push".into(),
        delivery_id: delivery.into(),
        normalized: Normalized::from_payload(Provider::GitHub, "push", &payload),
        headers: vec![],
        payload: payload.into(),
        observe_only: false,
    }
}

/// `sha256=<hex HMAC-SHA256(secret, body)>`.
pub fn github_signature(secret: &[u8], body: &[u8]) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret).unwrap();
    mac.update(body);
    let mut out = String::from("sha256=");
    for b in mac.finalize().into_bytes() {
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// A parsed HTTP response.
#[derive(Debug)]
pub struct HttpResponse {
    pub status: u16,
    pub head: String,
    pub body: String,
}

impl HttpResponse {
    /// The value of header `name` (case-insensitive), if present.
    pub fn header(&self, name: &str) -> Option<String> {
        self.head.lines().find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.eq_ignore_ascii_case(name).then(|| v.trim().to_owned())
        })
    }
}

/// Sends raw `head` (request line and headers, without the final blank line) and `body`;
/// reads the response until the server closes the connection.
///
/// A server that refuses a request early (413, 400) answers and closes without reading the
/// rest of the body. The unread bytes make the kernel reset the connection, so the body write
/// or the final read can fail after the response has arrived. That is fine as long as a
/// response was received; an empty one still fails the test.
pub async fn raw_request(addr: SocketAddr, head: &str, body: &[u8]) -> HttpResponse {
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    stream
        .write_all(format!("{head}\r\nConnection: close\r\n\r\n").as_bytes())
        .await
        .unwrap();
    if let Err(e) = stream.write_all(body).await {
        assert!(is_reset(&e), "writing the body: {e}");
    }
    let mut response = Vec::new();
    if let Err(e) = stream.read_to_end(&mut response).await {
        assert!(
            is_reset(&e) && !response.is_empty(),
            "reading the response ({} bytes so far): {e}",
            response.len()
        );
    }
    parse(&response)
}

fn is_reset(e: &std::io::Error) -> bool {
    matches!(
        e.kind(),
        std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::BrokenPipe
    )
}

pub fn parse(response: &[u8]) -> HttpResponse {
    let text = String::from_utf8_lossy(response).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let status = head.split(' ').nth(1).unwrap().parse().unwrap();
    HttpResponse {
        status,
        head: head.to_owned(),
        body: body.to_owned(),
    }
}

/// `POST path` with `headers` and `body` (Content-Length set).
pub async fn post(
    addr: SocketAddr,
    path: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> HttpResponse {
    let mut head = format!(
        "POST {path} HTTP/1.1\r\nHost: localhost\r\nContent-Length: {}",
        body.len()
    );
    for (k, v) in headers {
        let _ = write!(head, "\r\n{k}: {v}");
    }
    raw_request(addr, &head, body).await
}

/// `GET path`.
pub async fn get(addr: SocketAddr, path: &str) -> HttpResponse {
    raw_request(
        addr,
        &format!("GET {path} HTTP/1.1\r\nHost: localhost"),
        b"",
    )
    .await
}

/// A signed GitHub push to `/webhook/github`.
pub async fn post_github(
    addr: SocketAddr,
    secret: &[u8],
    delivery: &str,
    body: &[u8],
) -> HttpResponse {
    let sig = github_signature(secret, body);
    post(
        addr,
        "/webhook/github",
        &[
            ("Content-Type", "application/json"),
            ("X-GitHub-Event", "push"),
            ("X-GitHub-Delivery", delivery),
            ("X-Hub-Signature-256", &sig),
        ],
        body,
    )
    .await
}
