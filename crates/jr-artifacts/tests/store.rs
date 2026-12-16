//! Store-level tests over `MemoryStore`: round trip across chunks, commit visibility, path
//! validation, hash checks on upload and on read, delete.

// Test failures report by panicking.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::fmt::Write as _;

use bytes::Bytes;
use jr_artifacts::{
    ArtifactError, ArtifactPath, ArtifactStore, ArtifactStoreOptions, BuildRef, EntryKind,
    MAX_PATH_BYTES,
};
use jr_storage::{BlobStore, Key, MemoryStore};
use sha2::{Digest, Sha256};

fn store_with(chunk_bytes: usize) -> (MemoryStore, ArtifactStore<MemoryStore>) {
    let mem = MemoryStore::new();
    let store = ArtifactStore::new(
        mem.clone(),
        ArtifactStoreOptions {
            chunk_bytes,
            ..ArtifactStoreOptions::default()
        },
    );
    (mem, store)
}

fn build() -> BuildRef {
    BuildRef::new("folder/my job", 42).unwrap()
}

fn path(p: &str) -> ArtifactPath {
    ArtifactPath::new(p).unwrap()
}

fn data(len: usize) -> Vec<u8> {
    (0..len)
        .map(|i| u8::try_from(i * 31 % 251).unwrap())
        .collect()
}

/// Uploads `bytes` in uneven pieces and returns the upload id.
async fn upload(store: &ArtifactStore<MemoryStore>, b: &BuildRef, p: &str, bytes: &[u8]) -> String {
    let mut w = store.begin_upload(b, path(p)).unwrap();
    for piece in bytes.chunks(7) {
        w.write(piece).await.unwrap();
    }
    let id = w.id().to_owned();
    let record = w.finish(None).await.unwrap();
    assert_eq!(record.size, bytes.len() as u64);
    id
}

#[tokio::test]
async fn round_trip_across_chunks_and_ranges() {
    let (_, store) = store_with(16);
    let b = build();
    let bytes = data(100);
    let id = upload(&store, &b, "target/app.jar", &bytes).await;
    let empty = upload(&store, &b, "empty.txt", &[]).await;
    let summary = store.commit(&b, &[id, empty]).await.unwrap();
    assert_eq!(summary.file_count, 2);
    assert_eq!(summary.total_bytes, 100);

    let reader = store.open(&b, &path("target/app.jar")).await.unwrap();
    assert_eq!(reader.size(), 100);
    let expected_hash = Sha256::digest(&bytes)
        .iter()
        .fold(String::new(), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        });
    assert_eq!(reader.sha256(), expected_hash);
    assert_eq!(
        reader.read(0, 1000).await.unwrap(),
        Bytes::from(bytes.clone())
    );
    for (offset, len) in [(0, 16), (15, 2), (17, 40), (99, 5), (100, 5), (3, 0)] {
        let got = reader
            .read(u64::try_from(offset).unwrap(), len)
            .await
            .unwrap();
        let end = (offset + len).min(100);
        assert_eq!(got[..], bytes[offset..end], "{offset}+{len}");
    }
    let e = store.open(&b, &path("empty.txt")).await.unwrap();
    assert_eq!(e.size(), 0);
    assert_eq!(e.read(0, 10).await.unwrap(), Bytes::new());
}

#[tokio::test]
async fn uploads_are_invisible_until_committed_and_commit_replaces() {
    let (_, store) = store_with(8);
    let b = build();
    let first = upload(&store, &b, "a/b.txt", b"first").await;
    assert!(!store.stat(&b, None).await.unwrap().archived);
    assert!(matches!(
        store.open(&b, &path("a/b.txt")).await,
        Err(ArtifactError::NotFound(_))
    ));
    store
        .commit(&b, std::slice::from_ref(&first))
        .await
        .unwrap();
    // Committing again is not an error.
    store
        .commit(&b, std::slice::from_ref(&first))
        .await
        .unwrap();

    let second = upload(&store, &b, "a/b.txt", b"second version").await;
    let s = store.commit(&b, &[second]).await.unwrap();
    assert_eq!(s.file_count, 1);
    let r = store.open(&b, &path("a/b.txt")).await.unwrap();
    assert_eq!(&r.read(0, 100).await.unwrap()[..], b"second version");
    // The replaced upload is gone, so committing it again fails.
    assert!(matches!(
        store.commit(&b, &[first]).await,
        Err(ArtifactError::UnknownUpload(_))
    ));

    let stat = store.stat(&b, Some(&path("a"))).await.unwrap();
    assert_eq!(stat.kind, Some(EntryKind::Directory));
    let page = store.list(&b, None, "", 10, false).await.unwrap();
    assert_eq!(page.entries.len(), 1);
    assert_eq!(page.entries[0].name, "a");
}

#[tokio::test]
async fn path_traversal_and_bad_paths_rejected() {
    for bad in [
        "",
        "..",
        "../etc/passwd",
        "a/../../b",
        "./a",
        "a/./b",
        "/etc/passwd",
        "a//b",
        "a/",
        "a\\..\\b",
        "C:/windows",
        "a\0b",
        "a\nb",
    ] {
        assert!(
            matches!(ArtifactPath::new(bad), Err(ArtifactError::InvalidPath(_))),
            "{bad:?} accepted"
        );
    }
    assert!(ArtifactPath::new("x".repeat(256)).is_err(), "long segment");
    let long = vec!["x"; MAX_PATH_BYTES / 2 + 1].join("/");
    assert!(long.len() > MAX_PATH_BYTES);
    assert!(ArtifactPath::new(long).is_err(), "long path");
    // Unicode names, spaces and dots inside names are fine.
    for good in ["dossier/tâche ü.txt", "a/.hidden", "a/..b", "c:x/y"] {
        assert!(ArtifactPath::new(good).is_ok(), "{good:?} rejected");
    }
}

#[tokio::test]
async fn overlong_job_name_rejected_at_the_boundary() {
    let (_, store) = store_with(8);
    let b = BuildRef::new("j".repeat(600), 1).unwrap();
    assert!(matches!(
        store.begin_upload(&b, path("x")),
        Err(ArtifactError::Key(_))
    ));
}

#[tokio::test]
async fn declared_hash_mismatch_discards_the_upload() {
    let (mem, store) = store_with(4);
    let b = build();
    let mut w = store.begin_upload(&b, path("f")).unwrap();
    w.write(b"hello world").await.unwrap();
    let id = w.id().to_owned();
    assert!(matches!(
        w.finish(Some([0; 32])).await,
        Err(ArtifactError::UploadHashMismatch)
    ));
    let left = mem.list(&b.prefix().unwrap()).await.unwrap();
    assert!(left.is_empty(), "aborted upload left {left:?}");
    assert!(matches!(
        store.commit(&b, &[id]).await,
        Err(ArtifactError::UnknownUpload(_))
    ));
}

#[tokio::test]
async fn stored_chunk_hash_mismatch_detected_on_read() {
    let (mem, store) = store_with(4);
    let b = build();
    let id = upload(&store, &b, "f.bin", b"0123456789").await;
    store.commit(&b, std::slice::from_ref(&id)).await.unwrap();

    // Flip bytes of the second chunk in place, same length.
    let key = Key::new(format!("{}/uploads/{id}/c-000001", b.prefix().unwrap())).unwrap();
    assert!(mem.get(&key).await.unwrap().is_some());
    mem.put(&key, Bytes::from_static(b"XXXX")).await.unwrap();

    let r = store.open(&b, &path("f.bin")).await.unwrap();
    // The first chunk is still fine.
    assert_eq!(&r.read(0, 4).await.unwrap()[..], b"0123");
    match r.read(0, 10).await {
        Err(ArtifactError::HashMismatch { chunk, .. }) => assert_eq!(chunk, 1),
        other => panic!("expected a hash mismatch, got {other:?}"),
    }
    // A truncated chunk is corruption too.
    mem.put(&key, Bytes::from_static(b"45")).await.unwrap();
    assert!(matches!(r.read(4, 4).await, Err(ArtifactError::Corrupt(_))));
}

#[tokio::test]
async fn file_size_limit_enforced() {
    let mem = MemoryStore::new();
    let store = ArtifactStore::new(
        mem,
        ArtifactStoreOptions {
            chunk_bytes: 4,
            max_file_bytes: 10,
            ..ArtifactStoreOptions::default()
        },
    );
    let mut w = store.begin_upload(&build(), path("big")).unwrap();
    w.write(&[0; 10]).await.unwrap();
    assert!(matches!(w.write(&[0]).await, Err(ArtifactError::Limit(_))));
}

#[tokio::test]
async fn delete_removes_everything_and_only_that_build() {
    let (mem, store) = store_with(4);
    let b1 = BuildRef::new("job", 1).unwrap();
    let b10 = BuildRef::new("job", 10).unwrap();
    for b in [&b1, &b10] {
        let id = upload(&store, b, "x", b"data data").await;
        store.commit(b, &[id]).await.unwrap();
    }
    // An uncommitted upload is deleted too.
    upload(&store, &b1, "orphan", b"zz").await;
    store.delete(&b1).await.unwrap();
    store.delete(&b1).await.unwrap();
    let p1 = format!("{}/", b1.prefix().unwrap());
    let left: Vec<_> = mem
        .list(&b1.prefix().unwrap())
        .await
        .unwrap()
        .into_iter()
        .filter(|k| k.as_str().starts_with(&p1))
        .collect();
    assert!(left.is_empty(), "left {left:?}");
    assert!(!store.stat(&b1, None).await.unwrap().archived);
    let r = store.open(&b10, &path("x")).await.unwrap();
    assert_eq!(&r.read(0, 100).await.unwrap()[..], b"data data");
}
