//! gRPC API tests: a real server on `127.0.0.1:0` over a `MemoryStore`, called through the
//! generated `jr-proto` client, the same way the Java adapter and agents call it.

// Test failures report by panicking.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use bytes::Bytes;
use jr_artifacts::{
    ArtifactServiceConfig, ArtifactStore, ArtifactStoreOptions, ArtifactsService, BuildRef,
    TokenKey, TokenSigner,
};
use jr_proto::artifacts::v1 as pb;
use jr_storage::{BlobStore, Key, MemoryStore};
use pb::artifact_service_client::ArtifactServiceClient;
use pb::upload_request::Msg;
use sha2::{Digest, Sha256};
use tonic::Code;
use tonic::transport::Channel;

const KEY: [u8; 32] = [9; 32];
const JOB: &str = "folder/my job";

type Client = ArtifactServiceClient<Channel>;

/// Starts a server over `mem` with 8-byte chunks and 5-byte read messages, so reads cross
/// chunk and message boundaries.
async fn start(mem: MemoryStore) -> Client {
    start_with(mem, 64).await
}

/// As [`start`], with at most `uploads` concurrent `Upload` streams.
async fn start_with(mem: MemoryStore, uploads: usize) -> Client {
    let store = ArtifactStore::new(
        mem,
        ArtifactStoreOptions {
            chunk_bytes: 8,
            ..ArtifactStoreOptions::default()
        },
    );
    let cfg = ArtifactServiceConfig {
        read_message_bytes: 5,
        max_upload_message_bytes: 64,
        max_concurrent_uploads: uploads,
        ..ArtifactServiceConfig::default()
    };
    let service = ArtifactsService::new(store, cfg, TokenKey::new(&KEY).unwrap());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(jr_artifacts::serve(
        listener,
        service,
        jr_artifacts::ServeOptions::default(),
        std::future::pending(),
    ));
    ArtifactServiceClient::connect(format!("http://{addr}"))
        .await
        .unwrap()
}

#[allow(clippy::unnecessary_wraps, reason = "request fields are `Option`")]
fn build(n: u64) -> Option<pb::BuildRef> {
    Some(pb::BuildRef {
        job: JOB.into(),
        number: n,
    })
}

async fn token(c: &mut Client, n: u64) -> String {
    c.begin_archive(pb::BeginArchiveRequest { build: build(n) })
        .await
        .unwrap()
        .into_inner()
        .write_token
}

fn messages(token: &str, path: &str, data: &[u8], sha: Option<Vec<u8>>) -> Vec<pb::UploadRequest> {
    let mut out = vec![pb::UploadRequest {
        msg: Some(Msg::Header(pb::UploadHeader {
            write_token: token.into(),
            path: path.into(),
        })),
    }];
    for piece in data.chunks(13) {
        out.push(pb::UploadRequest {
            msg: Some(Msg::Data(piece.to_vec())),
        });
    }
    if let Some(sha256) = sha {
        out.push(pb::UploadRequest {
            msg: Some(Msg::Finish(pb::UploadFinish { sha256 })),
        });
    }
    out
}

async fn upload(
    c: &mut Client,
    msgs: Vec<pb::UploadRequest>,
) -> Result<pb::UploadResponse, tonic::Status> {
    c.upload(tokio_stream::iter(msgs))
        .await
        .map(tonic::Response::into_inner)
}

async fn read_all(c: &mut Client, n: u64, path: &str, offset: u64, limit: u64) -> Vec<u8> {
    let mut stream = c
        .read(pb::ReadRequest {
            build: build(n),
            path: path.into(),
            offset,
            limit,
        })
        .await
        .unwrap()
        .into_inner();
    let mut out = Vec::new();
    let mut expected_offset = offset;
    while let Some(msg) = stream.message().await.unwrap() {
        assert_eq!(msg.offset, expected_offset);
        assert!(msg.data.len() <= 5);
        expected_offset += msg.data.len() as u64;
        out.extend_from_slice(&msg.data);
    }
    out
}

#[tokio::test]
#[allow(clippy::too_many_lines, reason = "one scenario, step by step")]
async fn archive_browse_read_delete_end_to_end() {
    let mem = MemoryStore::new();
    let mut c = start(mem.clone()).await;
    let t = token(&mut c, 1).await;
    let jar: Vec<u8> = (0..=99u8).collect();
    let sha = Sha256::digest(&jar).to_vec();

    let up1 = upload(
        &mut c,
        messages(&t, "target/app.jar", &jar, Some(sha.clone())),
    )
    .await
    .unwrap();
    assert_eq!(up1.size, 100);
    assert_eq!(up1.sha256, sha);
    let up2 = upload(&mut c, messages(&t, "README", b"hello", None))
        .await
        .unwrap();

    // Not visible before Commit.
    let before = c
        .stat(pb::StatRequest {
            build: build(1),
            path: String::new(),
        })
        .await
        .unwrap()
        .into_inner();
    assert!(!before.archived);

    let commit = c
        .commit(pb::CommitRequest {
            build: build(1),
            upload_ids: vec![up1.upload_id, up2.upload_id],
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!((commit.file_count, commit.total_bytes), (2, 105));

    let root = c
        .list(pb::ListRequest {
            build: build(1),
            ..Default::default()
        })
        .await
        .unwrap()
        .into_inner();
    assert!(root.archived);
    let names: Vec<_> = root
        .entries
        .iter()
        .map(|e| (e.name.as_str(), e.kind))
        .collect();
    assert_eq!(
        names,
        [
            ("README", pb::EntryKind::File as i32),
            ("target", pb::EntryKind::Directory as i32)
        ]
    );
    let all = c
        .list(pb::ListRequest {
            build: build(1),
            recursive: true,
            limit: 1,
            ..Default::default()
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(all.entries.len(), 1);
    assert_eq!(all.next_page_token, "README");

    let st = c
        .stat(pb::StatRequest {
            build: build(1),
            path: "target/app.jar".into(),
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(st.kind, pb::EntryKind::File as i32);
    assert_eq!((st.size, st.sha256), (100, sha));

    assert_eq!(read_all(&mut c, 1, "target/app.jar", 0, 0).await, jar);
    assert_eq!(
        read_all(&mut c, 1, "target/app.jar", 7, 10).await,
        jar[7..17]
    );
    assert_eq!(read_all(&mut c, 1, "target/app.jar", 100, 0).await, b"");
    let past = c
        .read(pb::ReadRequest {
            build: build(1),
            path: "target/app.jar".into(),
            offset: 101,
            limit: 0,
        })
        .await;
    assert_eq!(past.unwrap_err().code(), Code::OutOfRange);
    let missing = c
        .read(pb::ReadRequest {
            build: build(1),
            path: "nope".into(),
            offset: 0,
            limit: 0,
        })
        .await;
    assert_eq!(missing.unwrap_err().code(), Code::NotFound);

    c.delete(pb::DeleteRequest { build: build(1) })
        .await
        .unwrap();
    let after = c
        .stat(pb::StatRequest {
            build: build(1),
            path: String::new(),
        })
        .await
        .unwrap()
        .into_inner();
    assert!(!after.archived);
    let key = Key::new("artifacts").unwrap();
    assert_eq!(mem.list(&key).await.unwrap(), Vec::<Key>::new());
}

#[tokio::test]
async fn upload_rejects_bad_tokens_paths_and_hashes() {
    let mut c = start(MemoryStore::new()).await;
    let t = token(&mut c, 1).await;

    let no_token = upload(&mut c, messages("", "a", b"x", None)).await;
    assert_eq!(no_token.unwrap_err().code(), Code::Unauthenticated);
    let expired =
        TokenSigner::new(TokenKey::new(&KEY).unwrap()).issue(&BuildRef::new(JOB, 1).unwrap(), 1);
    let r = upload(&mut c, messages(&expired, "a", b"x", None)).await;
    assert_eq!(r.unwrap_err().code(), Code::Unauthenticated);
    let foreign = TokenSigner::new(TokenKey::new(&[1; 32]).unwrap())
        .issue(&BuildRef::new(JOB, 1).unwrap(), u64::MAX);
    let r = upload(&mut c, messages(&foreign, "a", b"x", None)).await;
    assert_eq!(r.unwrap_err().code(), Code::Unauthenticated);

    for bad in ["../escape", "/abs", "a/../../b", "a\\b"] {
        let r = upload(&mut c, messages(&t, bad, b"x", None)).await;
        assert_eq!(r.unwrap_err().code(), Code::InvalidArgument, "{bad}");
    }
    let r = upload(&mut c, messages(&t, "a", b"abc", Some(vec![0; 32]))).await;
    assert_eq!(r.unwrap_err().code(), Code::InvalidArgument);
    let r = upload(&mut c, messages(&t, "a", b"abc", Some(vec![0; 3]))).await;
    assert_eq!(r.unwrap_err().code(), Code::InvalidArgument);

    // A data message before the header.
    let r = upload(
        &mut c,
        vec![pb::UploadRequest {
            msg: Some(Msg::Data(b"x".to_vec())),
        }],
    )
    .await;
    assert_eq!(r.unwrap_err().code(), Code::InvalidArgument);
    // A message over the configured 64-byte limit.
    let r = upload(
        &mut c,
        vec![
            messages(&t, "a", b"", None).remove(0),
            pb::UploadRequest {
                msg: Some(Msg::Data(vec![0; 65])),
            },
        ],
    )
    .await;
    assert_eq!(r.unwrap_err().code(), Code::ResourceExhausted);
}

/// `Upload` is the one call open without a client certificate. A client with no write token
/// that opens streams and sends nothing must not hold the upload permits and lock real
/// uploads out until the idle timeout (300 s by default).
#[tokio::test]
async fn upload_without_token_holds_no_upload_permit() {
    let mut c = start_with(MemoryStore::new(), 1).await;
    let t = token(&mut c, 1).await;

    // A stream that never sends its header, kept open for the whole test.
    let (idle_tx, idle_rx) = tokio::sync::mpsc::channel::<pb::UploadRequest>(1);
    let mut idle_client = c.clone();
    let idle = tokio::spawn(async move {
        idle_client
            .upload(tokio_stream::wrappers::ReceiverStream::new(idle_rx))
            .await
    });
    // Let the server accept the idle call before the real upload arrives.
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(!idle.is_finished(), "the idle call is still open");

    let up = upload(&mut c, messages(&t, "a.txt", b"real upload", None)).await;
    assert!(up.is_ok(), "a real upload was locked out: {up:?}");

    drop(idle_tx);
    idle.abort();
}

#[tokio::test]
async fn token_scope_upload_cannot_be_committed_to_another_build() {
    let mut c = start(MemoryStore::new()).await;
    let t1 = token(&mut c, 1).await;
    let up = upload(&mut c, messages(&t1, "a", b"data", None))
        .await
        .unwrap();
    let r = c
        .commit(pb::CommitRequest {
            build: build(2),
            upload_ids: vec![up.upload_id.clone()],
        })
        .await;
    assert_eq!(r.unwrap_err().code(), Code::FailedPrecondition);
    let r = c
        .commit(pb::CommitRequest {
            build: build(1),
            upload_ids: vec!["../../x".into()],
        })
        .await;
    assert_eq!(r.unwrap_err().code(), Code::InvalidArgument);
    c.commit(pb::CommitRequest {
        build: build(1),
        upload_ids: vec![up.upload_id],
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn corrupted_chunk_ends_read_with_data_loss() {
    let mem = MemoryStore::new();
    let mut c = start(mem.clone()).await;
    let t = token(&mut c, 3).await;
    let up = upload(&mut c, messages(&t, "f", b"0123456789abcdef", None))
        .await
        .unwrap();
    c.commit(pb::CommitRequest {
        build: build(3),
        upload_ids: vec![up.upload_id.clone()],
    })
    .await
    .unwrap();
    let prefix = BuildRef::new(JOB, 3).unwrap().prefix().unwrap();
    let key = Key::new(format!("{prefix}/uploads/{}/c-000001", up.upload_id)).unwrap();
    mem.put(&key, Bytes::from_static(b"XXXXXXXX"))
        .await
        .unwrap();

    let mut stream = c
        .read(pb::ReadRequest {
            build: build(3),
            path: "f".into(),
            offset: 0,
            limit: 0,
        })
        .await
        .unwrap()
        .into_inner();
    let mut got = Vec::new();
    let err = loop {
        match stream.message().await {
            Ok(Some(m)) => got.extend_from_slice(&m.data),
            Ok(None) => panic!("stream ended without an error"),
            Err(e) => break e,
        }
    };
    assert_eq!(err.code(), Code::DataLoss);
    // Only the verified first chunk was sent.
    assert_eq!(got, b"01234567");
}

/// Regression test for the constant ~45 ms p99 step on artifact downloads (2026-12-20
/// stock-versus-migrated comparison, B5 ARTGET): the gRPC port accepted connections with Nagle's
/// algorithm on, because tonic ignores its `tcp_nodelay` option for
/// `serve_with_incoming_shutdown`. The last small write of an answer (the trailers) then waited
/// for the client's delayed TCP acknowledgement, up to 40 ms on Linux.
#[tokio::test]
async fn answers_are_not_held_back_by_nagle() {
    let mut c = start(MemoryStore::new()).await;
    let t = token(&mut c, 4).await;
    let up = upload(&mut c, messages(&t, "f", b"0123456789", None))
        .await
        .unwrap();
    c.commit(pb::CommitRequest {
        build: build(4),
        upload_ids: vec![up.upload_id],
    })
    .await
    .unwrap();
    let mut stats = Vec::new();
    let mut reads = Vec::new();
    for _ in 0..41 {
        let started = std::time::Instant::now();
        c.stat(pb::StatRequest {
            build: build(4),
            path: "f".into(),
        })
        .await
        .unwrap();
        stats.push(started.elapsed());
        let started = std::time::Instant::now();
        assert_eq!(read_all(&mut c, 4, "f", 0, 0).await, b"0123456789");
        reads.push(started.elapsed());
    }
    for (what, mut times) in [("Stat", stats), ("Read", reads)] {
        times.sort();
        let median = times[times.len() / 2];
        assert!(
            median < std::time::Duration::from_millis(8),
            "median {what} round trip {median:?}: answers wait for delayed TCP acknowledgements"
        );
    }
}
