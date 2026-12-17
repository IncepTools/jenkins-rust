//! Garbage collection of uncommitted uploads: the TTL is respected, uncommitted data is
//! reclaimed, and committed artifacts are never deleted, including when a commit races with
//! a sweep.

// Test failures report by panicking.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::time::{Duration, Instant};

use bytes::Bytes;
use jr_artifacts::{
    ArtifactError, ArtifactPath, ArtifactStore, ArtifactStoreOptions, BuildRef, UploadGc,
    run_upload_gc,
};
use jr_storage::{BlobStore, Key, LocalFsStore, MemoryStore};

const TTL: Duration = Duration::from_secs(3600);

fn opts(chunk_bytes: usize) -> ArtifactStoreOptions {
    ArtifactStoreOptions {
        chunk_bytes,
        ..ArtifactStoreOptions::default()
    }
}

fn mem_store(chunk_bytes: usize) -> (MemoryStore, ArtifactStore<MemoryStore>) {
    let mem = MemoryStore::new();
    (mem.clone(), ArtifactStore::new(mem, opts(chunk_bytes)))
}

fn build(job: &str, n: u64) -> BuildRef {
    BuildRef::new(job, n).unwrap()
}

fn path(p: &str) -> ArtifactPath {
    ArtifactPath::new(p).unwrap()
}

async fn upload<S: BlobStore>(
    store: &ArtifactStore<S>,
    b: &BuildRef,
    p: &str,
    bytes: &[u8],
) -> String {
    let mut w = store.begin_upload(b, path(p)).unwrap();
    w.write(bytes).await.unwrap();
    let id = w.id().to_owned();
    w.finish(None).await.unwrap();
    id
}

async fn read_all<S: BlobStore>(store: &ArtifactStore<S>, b: &BuildRef, p: &str) -> Vec<u8> {
    let r = store.open(b, &path(p)).await.unwrap();
    r.read(0, usize::MAX).await.unwrap().to_vec()
}

/// Every key under the build's upload directory for `id`.
async fn upload_keys(mem: &impl BlobStore, b: &BuildRef, id: &str) -> Vec<Key> {
    let dir = b.prefix().unwrap().join(&format!("uploads/{id}")).unwrap();
    mem.list(&dir).await.unwrap()
}

#[tokio::test]
async fn uncommitted_upload_is_kept_until_the_ttl_then_reclaimed() {
    let (mem, store) = mem_store(4);
    let b = build("folder/job", 1);
    let id = upload(&store, &b, "a.bin", b"0123456789").await;
    assert_eq!(upload_keys(&mem, &b, &id).await.len(), 4); // 3 chunks + meta.json

    let mut gc = UploadGc::new(store.clone(), TTL);
    let t0 = Instant::now();
    let r = gc.sweep_at(t0).await;
    assert_eq!(
        (r.uploads_reclaimed, r.uploads_pending, r.errors),
        (0, 1, 0)
    );
    let r = gc
        .sweep_at(t0 + TTL.saturating_sub(Duration::from_secs(1)))
        .await;
    assert_eq!((r.uploads_reclaimed, r.uploads_pending), (0, 1));
    assert_eq!(upload_keys(&mem, &b, &id).await.len(), 4);

    let r = gc.sweep_at(t0 + TTL).await;
    assert_eq!(r.uploads_reclaimed, 1);
    assert_eq!(r.bytes_reclaimed, 10);
    assert_eq!(r.uploads_pending, 0);
    assert_eq!(upload_keys(&mem, &b, &id).await, Vec::<Key>::new());

    // Nothing left to do.
    assert_eq!(
        gc.sweep_at(t0 + TTL * 2).await,
        jr_artifacts::GcReport::default()
    );
}

/// A new collector (a restart) starts every clock again: it can only delay a deletion.
#[tokio::test]
async fn a_restart_resets_the_clock() {
    let (mem, store) = mem_store(4);
    let b = build("job", 2);
    let id = upload(&store, &b, "a", b"x").await;
    let t0 = Instant::now();
    UploadGc::new(store.clone(), TTL).sweep_at(t0).await;
    let r = UploadGc::new(store.clone(), TTL)
        .sweep_at(t0 + TTL * 10)
        .await;
    assert_eq!(r.uploads_reclaimed, 0);
    assert_eq!(upload_keys(&mem, &b, &id).await.len(), 2);
}

#[tokio::test]
async fn committed_uploads_are_never_deleted() {
    let (mem, store) = mem_store(3);
    let mut committed = Vec::new();
    // Several jobs (different shards) and builds, each with committed and loose uploads.
    for (job, n) in [
        ("alpha", 1),
        ("alpha", 10),
        ("beta/x", 1),
        ("Zed", 7),
        ("ü", 3),
    ] {
        let b = build(job, n);
        let keep = upload(&store, &b, "keep.txt", job.as_bytes()).await;
        let also = upload(&store, &b, "dir/also.txt", b"also kept").await;
        store
            .commit(&b, &[keep.clone(), also.clone()])
            .await
            .unwrap();
        let loose = upload(&store, &b, "loose.txt", b"never committed").await;
        committed.push((b, keep, also, loose));
    }
    let before: Vec<Vec<Key>> = {
        let mut v = Vec::new();
        for (b, keep, also, _) in &committed {
            v.push(upload_keys(&mem, b, keep).await);
            v.push(upload_keys(&mem, b, also).await);
        }
        v
    };

    let mut gc = UploadGc::new(store.clone(), Duration::ZERO);
    let r = gc.sweep().await;
    assert_eq!(r.uploads_reclaimed, 5);
    assert_eq!(r.errors, 0);
    // A second and third sweep find nothing more.
    assert_eq!(gc.sweep().await.uploads_reclaimed, 0);
    assert_eq!(gc.sweep().await.uploads_reclaimed, 0);

    let mut after = Vec::new();
    for (b, keep, also, loose) in &committed {
        after.push(upload_keys(&mem, b, keep).await);
        after.push(upload_keys(&mem, b, also).await);
        assert_eq!(upload_keys(&mem, b, loose).await, Vec::<Key>::new());
        assert_eq!(read_all(&store, b, "keep.txt").await, b.job().as_bytes());
        assert_eq!(read_all(&store, b, "dir/also.txt").await, b"also kept");
    }
    assert_eq!(before, after);
}

#[tokio::test]
async fn committed_uploads_survive_on_local_disk_too() {
    let dir = tempfile::tempdir().unwrap();
    let fs = LocalFsStore::open(dir.path()).await.unwrap();
    let store = ArtifactStore::new(fs, opts(5));
    let b = build("disk-job", 4);
    let keep = upload(&store, &b, "keep.txt", b"committed bytes").await;
    store.commit(&b, &[keep]).await.unwrap();
    upload(&store, &b, "loose.txt", b"loose").await;

    let r = UploadGc::new(store.clone(), Duration::ZERO).sweep().await;
    assert_eq!((r.uploads_reclaimed, r.errors), (1, 0));
    assert_eq!(read_all(&store, &b, "keep.txt").await, b"committed bytes");
}

/// An upload whose writer is still alive in this process is not touched, however old.
#[tokio::test]
async fn running_upload_is_left_alone() {
    let (mem, store) = mem_store(4);
    let b = build("job", 5);
    let mut w = store.begin_upload(&b, path("big.bin")).unwrap();
    w.write(b"0123456789").await.unwrap(); // two full chunks stored, two bytes buffered
    let id = w.id().to_owned();
    assert_eq!(upload_keys(&mem, &b, &id).await.len(), 2);

    let mut gc = UploadGc::new(store.clone(), Duration::ZERO);
    let r = gc.sweep().await;
    assert_eq!((r.uploads_reclaimed, r.uploads_pending), (0, 0));

    w.finish(None).await.unwrap();
    store.commit(&b, std::slice::from_ref(&id)).await.unwrap();
    assert_eq!(gc.sweep().await.uploads_reclaimed, 0);
    assert_eq!(read_all(&store, &b, "big.bin").await, b"0123456789");
}

/// A cancelled stream leaves chunks without `meta.json`; they are reclaimed, with the bytes
/// estimated from the chunk count.
#[tokio::test]
async fn abandoned_unfinished_upload_is_reclaimed() {
    let (mem, store) = mem_store(4);
    let b = build("job", 6);
    let mut w = store.begin_upload(&b, path("cut.bin")).unwrap();
    w.write(b"012345678").await.unwrap();
    let id = w.id().to_owned();
    drop(w);
    assert_eq!(upload_keys(&mem, &b, &id).await.len(), 2);

    let r = UploadGc::new(store.clone(), Duration::ZERO).sweep().await;
    assert_eq!(r.uploads_reclaimed, 1);
    assert_eq!(r.bytes_reclaimed, 8);
    assert_eq!(upload_keys(&mem, &b, &id).await, Vec::<Key>::new());
}

/// When the manifest cannot be read, the build's uploads are kept: never guess.
#[tokio::test]
async fn unreadable_manifest_keeps_everything() {
    let (mem, store) = mem_store(4);
    let b = build("job", 8);
    let keep = upload(&store, &b, "keep", b"data").await;
    store.commit(&b, std::slice::from_ref(&keep)).await.unwrap();
    let loose = upload(&store, &b, "loose", b"data").await;
    let manifest = b.prefix().unwrap().join("manifest.json").unwrap();
    mem.put(&manifest, Bytes::from_static(b"{not json"))
        .await
        .unwrap();

    let r = UploadGc::new(store.clone(), Duration::ZERO).sweep().await;
    assert_eq!(r.uploads_reclaimed, 0);
    assert_eq!(r.errors, 1);
    assert_eq!(upload_keys(&mem, &b, &keep).await.len(), 2);
    assert_eq!(upload_keys(&mem, &b, &loose).await.len(), 2);
}

/// Keys this service would never write (no exact round trip to a build) are left alone.
#[tokio::test]
async fn foreign_keys_are_not_touched() {
    let (mem, store) = mem_store(4);
    let id = "0123456789abcdef0123456789abcdef";
    let foreign = [
        format!("artifacts/6a6f62/007/uploads/{id}/meta.json"), // leading zero
        format!("artifacts/6A6F62/7/uploads/{id}/c-000000"),    // upper-case hex
        format!("artifacts/6a6f62/7/uploads/{id}/extra/c-000000"), // too deep
        "artifacts/6a6f62/7/uploads/not-an-id/c-000000".to_owned(),
        format!("artifacts/6a6f6/7/uploads/{id}/c-000000"), // odd hex
    ];
    for k in &foreign {
        mem.put(&Key::new(k.as_str()).unwrap(), Bytes::from_static(b"x"))
            .await
            .unwrap();
    }
    let r = UploadGc::new(store, Duration::ZERO).sweep().await;
    assert_eq!(r.uploads_reclaimed, 0);
    for k in &foreign {
        assert!(
            mem.get(&Key::new(k.as_str()).unwrap())
                .await
                .unwrap()
                .is_some(),
            "{k}"
        );
    }
}

/// Commit and sweep run at the same time, many times. Whatever the interleaving, a commit
/// that succeeds always leaves a fully readable file, and a commit that loses fails with
/// `UnknownUpload` and leaves no manifest entry.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn commit_racing_with_a_sweep_never_loses_committed_data() {
    let (_mem, store) = mem_store(2);
    let mut won = 0;
    let mut lost = 0;
    for n in 0..100u64 {
        let b = build("race", n);
        let id = upload(&store, &b, "f.txt", b"payload").await;

        let gc_task = tokio::spawn({
            let store = store.clone();
            async move { UploadGc::new(store, Duration::ZERO).sweep().await }
        });
        let commit_task = tokio::spawn({
            let store = store.clone();
            let b = b.clone();
            let id = id.clone();
            async move { store.commit(&b, &[id]).await }
        });
        let commit = commit_task.await.unwrap();
        gc_task.await.unwrap();

        match commit {
            Ok(_) => {
                won += 1;
                assert_eq!(read_all(&store, &b, "f.txt").await, b"payload", "build {n}");
            }
            Err(ArtifactError::UnknownUpload(_)) => {
                lost += 1;
                let m = store.manifest(&b).await.unwrap();
                assert!(m.is_none_or(|m| m.files.is_empty()), "build {n}");
            }
            Err(e) => panic!("build {n}: unexpected error {e}"),
        }
    }
    // A last sweep after all commits must not touch any committed file.
    UploadGc::new(store.clone(), Duration::ZERO).sweep().await;
    for n in 0..100u64 {
        let b = build("race", n);
        if store.manifest(&b).await.unwrap().is_some() {
            assert_eq!(read_all(&store, &b, "f.txt").await, b"payload", "build {n}");
        }
    }
    assert_eq!(won + lost, 100);
}

/// The background task reclaims on its interval and stops when told to.
#[tokio::test]
async fn background_task_runs_and_stops_on_shutdown() {
    let (mem, store) = mem_store(4);
    let b = build("job", 9);
    let id = upload(&store, &b, "a", b"abc").await;
    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    let task = tokio::spawn(run_upload_gc(
        store.clone(),
        Duration::ZERO,
        Duration::from_millis(20),
        stop_rx,
    ));
    let deadline = Instant::now() + Duration::from_secs(10);
    while !upload_keys(&mem, &b, &id).await.is_empty() {
        assert!(Instant::now() < deadline, "the collector never ran");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    stop_tx.send_replace(true);
    tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .expect("the collector did not stop")
        .unwrap();
}
