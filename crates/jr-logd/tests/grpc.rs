//! gRPC API tests: a real server on `127.0.0.1:0` over a `MemoryStore`, called through the
//! generated `jr-proto` client, the same way the Java adapter calls it.

// Test failures report by panicking.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::time::Duration;

use jr_logd::{
    BuildRef, LogServiceConfig, LogStore, LogStoreOptions, LogdService, TokenKey, TokenSigner,
};
use jr_proto::logd::v1 as pb;
use jr_storage::MemoryStore;
use pb::log_service_client::LogServiceClient;
use tonic::Code;
use tonic::transport::Channel;

const KEY: [u8; 32] = [7; 32];
const JOB: &str = "folder/my job";

type Client = LogServiceClient<Channel>;

/// Starts a server over `store` and returns a connected client. Small segments (64 bytes)
/// make reads cross segment boundaries.
async fn start_on(store: MemoryStore, cfg: LogServiceConfig) -> Client {
    start_with(store, cfg, 64).await
}

async fn start_with(store: MemoryStore, cfg: LogServiceConfig, segment_size: usize) -> Client {
    let logs = LogStore::new(
        store,
        LogStoreOptions {
            segment_size,
            compression_level: 1,
        },
    );
    let service = LogdService::new(logs, cfg, TokenKey::new(&KEY).unwrap());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(jr_logd::serve(
        listener,
        service,
        jr_logd::ServeOptions::default(),
        std::future::pending(),
    ));
    LogServiceClient::connect(format!("http://{addr}"))
        .await
        .unwrap()
        .max_decoding_message_size(16 << 20)
        .max_encoding_message_size(16 << 20)
}

async fn start() -> Client {
    start_on(MemoryStore::new(), LogServiceConfig::default()).await
}

#[allow(clippy::unnecessary_wraps, reason = "matches the optional proto field")]
fn build(n: u64) -> Option<pb::BuildRef> {
    Some(pb::BuildRef {
        job: JOB.into(),
        number: n,
    })
}

async fn open(c: &mut Client, n: u64) -> pb::OpenResponse {
    c.open(pb::OpenRequest { build: build(n) })
        .await
        .unwrap()
        .into_inner()
}

/// Sends one Append stream: the token in the first message, then one message per chunk.
async fn append(c: &mut Client, token: &str, chunks: &[&[u8]]) -> Result<u64, tonic::Status> {
    let mut msgs: Vec<pb::AppendRequest> = chunks
        .iter()
        .map(|d| pb::AppendRequest {
            write_token: String::new(),
            data: d.to_vec(),
        })
        .collect();
    if msgs.is_empty() {
        msgs.push(pb::AppendRequest::default());
    }
    token.clone_into(&mut msgs[0].write_token);
    c.append(tokio_stream::iter(msgs))
        .await
        .map(|r| r.into_inner().length)
}

async fn read(c: &mut Client, n: u64, offset: u64, limit: u64) -> pb::ReadResponse {
    c.read(pb::ReadRequest {
        build: build(n),
        offset,
        limit,
    })
    .await
    .unwrap()
    .into_inner()
}

async fn stat(c: &mut Client, n: u64) -> pb::StatResponse {
    c.stat(pb::StatRequest { build: build(n) })
        .await
        .unwrap()
        .into_inner()
}

async fn close(c: &mut Client, n: u64) -> Result<u64, tonic::Status> {
    c.close(pb::CloseRequest { build: build(n) })
        .await
        .map(|r| r.into_inner().length)
}

async fn delete(c: &mut Client, n: u64) {
    c.delete(pb::DeleteRequest { build: build(n) })
        .await
        .unwrap();
}

/// Next Tail message, failing the test if none arrives in time.
async fn next(tail: &mut tonic::Streaming<pb::TailResponse>) -> Option<pb::TailResponse> {
    tokio::time::timeout(Duration::from_secs(10), tail.message())
        .await
        .expect("tail timed out")
        .unwrap()
}

#[tokio::test]
async fn full_lifecycle() {
    let mut c = start().await;
    let opened = open(&mut c, 1).await;
    assert_eq!(opened.length, 0);
    assert_eq!(opened.token_ttl_seconds, 900);
    assert!(stat(&mut c, 1).await.exists, "Open creates the log");

    // ANSI colours, a ConsoleNote-like escape, CRLF, invalid UTF-8 and a NUL: stored as is.
    let first: Vec<u8> =
        b"\x1b[8mha:////4LkA\x1b[0m[Pipeline] Start\r\n\xff\xfe\x00 \xc3\xa9t\xc3\xa9\n"
            .iter()
            .copied()
            .cycle()
            .take(150)
            .collect();
    let (part1, part2) = first.split_at(70);
    let len = append(&mut c, &opened.write_token, &[part1, part2])
        .await
        .unwrap();
    assert_eq!(len, 150);

    // Byte-exact reads: whole log, a range crossing segments, and past the end.
    let resp = read(&mut c, 1, 0, 0).await;
    assert_eq!(resp.data, first);
    assert_eq!((resp.length, resp.closed), (150, false));
    assert_eq!(read(&mut c, 1, 60, 10).await.data, &first[60..70]);
    assert_eq!(read(&mut c, 1, 500, 10).await.data, b"");

    // Tail from offset 100 sees the existing bytes, then live bytes, then ends on Close.
    let mut tail = c
        .tail(pb::TailRequest {
            build: build(1),
            offset: 100,
        })
        .await
        .unwrap()
        .into_inner();
    let m = next(&mut tail).await.unwrap();
    assert_eq!(m.data, &first[100..]);
    assert_eq!((m.next_offset, m.closed), (150, false));

    let second = b"live line\n".to_vec();
    let len = append(&mut c, &opened.write_token, &[&second])
        .await
        .unwrap();
    assert_eq!(len, 160);
    let m = next(&mut tail).await.unwrap();
    assert_eq!(m.data, second);
    assert_eq!(m.next_offset, 160);

    assert_eq!(close(&mut c, 1).await.unwrap(), 160);
    let mut last = next(&mut tail).await.unwrap();
    while !last.closed {
        assert!(last.data.is_empty(), "no bytes after the end");
        last = next(&mut tail).await.unwrap();
    }
    assert_eq!(last.next_offset, 160);
    assert!(next(&mut tail).await.is_none(), "Tail ends after closed");

    let st = stat(&mut c, 1).await;
    assert_eq!((st.exists, st.length, st.closed), (true, 160, true));
    assert_eq!(close(&mut c, 1).await.unwrap(), 160, "Close is idempotent");

    let mut all = first.clone();
    all.extend_from_slice(&second);
    let resp = read(&mut c, 1, 0, 0).await;
    assert_eq!(resp.data, all);
    assert!(resp.closed);

    delete(&mut c, 1).await;
    delete(&mut c, 1).await;
    let st = stat(&mut c, 1).await;
    assert!(!st.exists);
    let err = c
        .read(pb::ReadRequest {
            build: build(1),
            offset: 0,
            limit: 0,
        })
        .await
        .unwrap_err();
    assert_eq!(err.code(), Code::NotFound);
}

#[tokio::test]
async fn tail_of_closed_log_returns_everything_and_ends() {
    let mut c = start().await;
    let t = open(&mut c, 2).await.write_token;
    let data = vec![b'x'; 300];
    append(&mut c, &t, &[&data]).await.unwrap();
    close(&mut c, 2).await.unwrap();

    let mut tail = c
        .tail(pb::TailRequest {
            build: build(2),
            offset: 0,
        })
        .await
        .unwrap()
        .into_inner();
    let mut got = Vec::new();
    loop {
        let m = next(&mut tail).await.unwrap();
        got.extend_from_slice(&m.data);
        assert_eq!(m.next_offset, got.len() as u64);
        if m.closed {
            break;
        }
    }
    assert_eq!(got, data);
    assert!(next(&mut tail).await.is_none());
}

#[tokio::test]
async fn bad_expired_and_wrong_build_tokens_are_unauthenticated() {
    let mut c = start().await;
    let good = open(&mut c, 3).await.write_token;
    open(&mut c, 4).await;
    let signer = TokenSigner::new(TokenKey::new(&KEY).unwrap());
    let b3 = BuildRef::new(JOB, 3).unwrap();

    let expired = signer.issue(&b3, 1);
    let other_key = TokenSigner::new(TokenKey::new(&[8; 32]).unwrap()).issue(&b3, u64::MAX);
    // Same signature, build number changed from 3 to 4.
    let parts: Vec<&str> = good.split('.').collect();
    assert_eq!(parts[2], "3");
    let wrong_build = [parts[0], parts[1], "4", parts[3], parts[4]].join(".");

    for (name, token) in [
        ("garbage", "not-a-token"),
        ("empty", ""),
        ("expired", expired.as_str()),
        ("other key", other_key.as_str()),
        ("wrong build", wrong_build.as_str()),
    ] {
        let err = append(&mut c, token, &[b"nope"]).await.unwrap_err();
        assert_eq!(err.code(), Code::Unauthenticated, "{name}: {err:?}");
    }
    assert_eq!(stat(&mut c, 3).await.length, 0);
    assert_eq!(stat(&mut c, 4).await.length, 0);
    assert_eq!(append(&mut c, &good, &[b"ok"]).await.unwrap(), 2);
}

#[tokio::test]
async fn oversized_message_is_rejected_and_nothing_is_stored() {
    let mut c = start_with(MemoryStore::new(), LogServiceConfig::default(), 1024 * 1024).await;
    let t = open(&mut c, 5).await.write_token;
    let big = vec![b'a'; 1024 * 1024 + 1];
    let err = append(&mut c, &t, &[b"before", &big]).await.unwrap_err();
    assert_eq!(err.code(), Code::ResourceExhausted, "{err:?}");
    assert_eq!(
        stat(&mut c, 5).await.length,
        0,
        "failed stream is not stored"
    );

    // Exactly 1 MiB is accepted.
    let max = vec![b'b'; 1024 * 1024];
    assert_eq!(append(&mut c, &t, &[&max]).await.unwrap(), 1024 * 1024);
}

#[tokio::test]
async fn reopen_resumes_at_current_length() {
    let store = MemoryStore::new();
    let mut c = start_on(store.clone(), LogServiceConfig::default()).await;
    let t = open(&mut c, 6).await.write_token;
    append(&mut c, &t, &[b"abc"]).await.unwrap();

    let again = open(&mut c, 6).await;
    assert_eq!(again.length, 3);
    append(&mut c, &again.write_token, &[b"def"]).await.unwrap();

    // A restarted service on the same storage resumes too.
    let mut c2 = start_on(store, LogServiceConfig::default()).await;
    let after_restart = open(&mut c2, 6).await;
    assert_eq!(after_restart.length, 6);
    append(&mut c2, &after_restart.write_token, &[b"ghi"])
        .await
        .unwrap();
    assert_eq!(read(&mut c2, 6, 0, 0).await.data, b"abcdefghi");
}

#[tokio::test]
async fn open_or_append_on_closed_log_fails_precondition() {
    let mut c = start().await;
    let t = open(&mut c, 7).await.write_token;
    append(&mut c, &t, &[b"done"]).await.unwrap();
    close(&mut c, 7).await.unwrap();

    let err = c
        .open(pb::OpenRequest { build: build(7) })
        .await
        .unwrap_err();
    assert_eq!(err.code(), Code::FailedPrecondition);
    let err = append(&mut c, &t, &[b"late"]).await.unwrap_err();
    assert_eq!(err.code(), Code::FailedPrecondition);
    assert_eq!(read(&mut c, 7, 0, 0).await.data, b"done");
}

#[tokio::test]
async fn read_is_capped_by_server() {
    let cfg = LogServiceConfig {
        max_read_bytes: 10,
        ..LogServiceConfig::default()
    };
    let mut c = start_on(MemoryStore::new(), cfg).await;
    let t = open(&mut c, 8).await.write_token;
    append(&mut c, &t, &[&[b'z'; 100]]).await.unwrap();
    let r = read(&mut c, 8, 5, 1000).await;
    assert_eq!(r.data.len(), 10);
    assert_eq!(r.length, 100);
    assert_eq!(
        read(&mut c, 8, 0, 0).await.data.len(),
        10,
        "limit 0 means the cap"
    );
}

#[tokio::test]
async fn invalid_requests_are_rejected() {
    let mut c = start().await;
    // Append with a valid token for a log that was never opened.
    let t = TokenSigner::new(TokenKey::new(&KEY).unwrap())
        .issue(&BuildRef::new(JOB, 9).unwrap(), u64::MAX);
    assert_eq!(
        append(&mut c, &t, &[b"x"]).await.unwrap_err().code(),
        Code::NotFound
    );
    // Empty Append stream.
    let err = c
        .append(tokio_stream::iter(Vec::<pb::AppendRequest>::new()))
        .await
        .unwrap_err();
    assert_eq!(err.code(), Code::InvalidArgument);
    // Missing build, empty job name.
    let err = c.open(pb::OpenRequest { build: None }).await.unwrap_err();
    assert_eq!(err.code(), Code::InvalidArgument);
    let err = c
        .stat(pb::StatRequest {
            build: Some(pb::BuildRef {
                job: String::new(),
                number: 1,
            }),
        })
        .await
        .unwrap_err();
    assert_eq!(err.code(), Code::InvalidArgument);
    // Close and Tail of a missing log.
    assert_eq!(close(&mut c, 10).await.unwrap_err().code(), Code::NotFound);
    let err = c
        .tail(pb::TailRequest {
            build: build(10),
            offset: 0,
        })
        .await
        .unwrap_err();
    assert_eq!(err.code(), Code::NotFound);
}

#[tokio::test]
async fn open_logs_are_bounded() {
    let cfg = LogServiceConfig {
        max_open_logs: 1,
        ..LogServiceConfig::default()
    };
    let mut c = start_on(MemoryStore::new(), cfg).await;
    // An idle log is evicted to make room, so opening many builds one after another works.
    open(&mut c, 11).await;
    open(&mut c, 12).await;

    // A running Tail keeps its log in memory, so the map is full.
    let _tail = c
        .tail(pb::TailRequest {
            build: build(12),
            offset: 0,
        })
        .await
        .unwrap()
        .into_inner();
    let err = c
        .open(pb::OpenRequest { build: build(13) })
        .await
        .unwrap_err();
    assert_eq!(err.code(), Code::ResourceExhausted);
}

#[tokio::test]
async fn stop_streams_ends_running_tails_for_shutdown() {
    let logs = LogStore::new(MemoryStore::new(), LogStoreOptions::default());
    let service = LogdService::new(
        logs,
        LogServiceConfig::default(),
        TokenKey::new(&KEY).unwrap(),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(jr_logd::serve(
        listener,
        service.clone(),
        jr_logd::ServeOptions::default(),
        std::future::pending(),
    ));
    let mut c = LogServiceClient::connect(format!("http://{addr}"))
        .await
        .unwrap();

    open(&mut c, 14).await;
    let mut tail = c
        .tail(pb::TailRequest {
            build: build(14),
            offset: 0,
        })
        .await
        .unwrap()
        .into_inner();
    service.stop_streams();
    assert!(next(&mut tail).await.is_none(), "Tail ends without closed");
}

#[tokio::test]
async fn open_stream_becomes_readable_after_flush_interval() {
    // Real time with a short interval: tokio's paused clock would also fire the idle timeouts
    // while the test waits on real sockets.
    let cfg = LogServiceConfig {
        flush_interval: Duration::from_millis(50),
        ..LogServiceConfig::default()
    };
    let mut c = start_on(MemoryStore::new(), cfg).await;
    let token = open(&mut c, 15).await.write_token;

    let (tx, rx) = tokio::sync::mpsc::channel(4);
    tx.send(pb::AppendRequest {
        write_token: token,
        data: b"still running\n".to_vec(),
    })
    .await
    .unwrap();
    let mut appender = c.clone();
    let call = tokio::spawn(async move {
        appender
            .append(tokio_stream::wrappers::ReceiverStream::new(rx))
            .await
    });

    // The stream stays open, yet the bytes become readable.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        if read(&mut c, 15, 0, 0).await.data == b"still running\n" {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "bytes never flushed"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // More bytes on the same stream extend the same (partial) segment.
    tx.send(pb::AppendRequest {
        write_token: String::new(),
        data: b"more\n".to_vec(),
    })
    .await
    .unwrap();
    drop(tx);
    let len = call.await.unwrap().unwrap().into_inner().length;
    assert_eq!(len, 19);
    assert_eq!(read(&mut c, 15, 0, 0).await.data, b"still running\nmore\n");
}

#[tokio::test]
async fn large_append_with_small_segments_is_fast() {
    // Regression: 64-byte segments and a 1 MiB message used to take over 30 s (the manifest
    // was rewritten after every segment) and hit the storage timeout.
    let mut c = start().await;
    let t = open(&mut c, 16).await.write_token;
    let data: Vec<u8> = (0..1024 * 1024u32)
        .map(|i| u8::try_from(i % 251).unwrap())
        .collect();
    let len = tokio::time::timeout(Duration::from_secs(20), append(&mut c, &t, &[&data]))
        .await
        .expect("append too slow")
        .unwrap();
    assert_eq!(len, 1024 * 1024);
    let mut got = Vec::new();
    while (got.len() as u64) < len {
        got.extend(read(&mut c, 16, got.len() as u64, 0).await.data);
    }
    assert_eq!(got, data);
}
