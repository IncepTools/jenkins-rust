//! Behaviour tests for log storage. Test names that start with a golden-corpus id
//! (`tests/golden/corpus.toml`) cover that case at the storage level.

// Test failures report by panicking.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use jr_logd::{BuildRef, LogError, LogStore, LogStoreOptions};
use jr_storage::{BlobStore, Key, MemoryStore};

fn store(segment_size: usize) -> LogStore<MemoryStore> {
    LogStore::new(
        MemoryStore::new(),
        LogStoreOptions {
            segment_size,
            compression_level: 1,
        },
    )
}

fn build(n: u64) -> BuildRef {
    BuildRef::new("folder/job", n).unwrap()
}

async fn write_all(logs: &LogStore<MemoryStore>, b: &BuildRef, chunks: &[&[u8]]) {
    let mut w = logs.open_writer(b).await.unwrap();
    for c in chunks {
        w.append(c).await.unwrap();
    }
    w.close().await.unwrap();
}

async fn read_all(logs: &LogStore<MemoryStore>, b: &BuildRef) -> Vec<u8> {
    logs.read(b, 0, usize::MAX).await.unwrap().to_vec()
}

// ---- golden corpus: log-unicode-ansi ------------------------------------------------------

#[tokio::test]
async fn log_unicode_ansi_is_byte_exact() {
    let text = "héllo 👋 שלום \x1b[31mred\x1b[0m\r\n\u{0}nul\n".as_bytes();
    let logs = store(7); // tiny segments: splits inside multi-byte characters on purpose
    write_all(&logs, &build(1), &[text]).await;
    assert_eq!(read_all(&logs, &build(1)).await, text);
}

// ---- golden corpus: log-long-lines ---------------------------------------------------------

#[tokio::test]
async fn log_long_lines_without_trailing_newline() {
    let line = vec![b'x'; 300_000];
    let logs = store(64 * 1024);
    write_all(&logs, &build(1), &[&line]).await;
    let got = read_all(&logs, &build(1)).await;
    assert_eq!(got.len(), line.len());
    assert_eq!(got, line);
    assert_eq!(
        logs.manifest(&build(1))
            .await
            .unwrap()
            .unwrap()
            .segments
            .len(),
        5
    );
}

// ---- golden corpus: log-parallel-steps (storage level: many small interleaved appends) ------

#[tokio::test]
async fn log_parallel_steps_many_small_appends() {
    let logs = store(100);
    let mut expected = Vec::new();
    let mut w = logs.open_writer(&build(1)).await.unwrap();
    for i in 0..1000 {
        let line = format!("[branch-{}] line {i}\n", i % 3);
        expected.extend_from_slice(line.as_bytes());
        w.append(line.as_bytes()).await.unwrap();
    }
    w.close().await.unwrap();
    assert_eq!(read_all(&logs, &build(1)).await, expected);
}

// ---- reading -------------------------------------------------------------------------------

#[tokio::test]
async fn range_reads_across_segment_boundaries() {
    let data: Vec<u8> = (0..=255u8).cycle().take(1000).collect();
    let logs = store(64);
    write_all(&logs, &build(1), &[&data]).await;
    for (offset, limit) in [(0, 1), (63, 2), (64, 64), (100, 500), (999, 10), (0, 1000)] {
        let got = logs.read(&build(1), offset, limit).await.unwrap();
        let start = usize::try_from(offset).unwrap();
        let end = (start + limit).min(data.len());
        assert_eq!(&got[..], &data[start..end], "offset {offset} limit {limit}");
    }
}

#[tokio::test]
async fn read_past_end_and_zero_limit_are_empty() {
    let logs = store(10);
    write_all(&logs, &build(1), &[b"abc"]).await;
    assert!(logs.read(&build(1), 3, 10).await.unwrap().is_empty());
    assert!(logs.read(&build(1), 100, 10).await.unwrap().is_empty());
    assert!(logs.read(&build(1), 0, 0).await.unwrap().is_empty());
}

#[tokio::test]
async fn empty_log_closes_and_reads_empty() {
    let logs = store(10);
    write_all(&logs, &build(1), &[]).await;
    let m = logs.manifest(&build(1)).await.unwrap().unwrap();
    assert!(m.closed);
    assert_eq!(m.total_len, 0);
    assert_eq!(read_all(&logs, &build(1)).await, b"");
}

#[tokio::test]
async fn unknown_build_is_not_found() {
    let logs = store(10);
    assert!(matches!(
        logs.read(&build(9), 0, 10).await,
        Err(LogError::NotFound)
    ));
}

#[tokio::test]
async fn readers_see_only_flushed_data() {
    let logs = store(1000);
    let mut w = logs.open_writer(&build(1)).await.unwrap();
    w.append(b"partial").await.unwrap();
    assert!(
        logs.manifest(&build(1)).await.unwrap().is_none(),
        "nothing flushed yet"
    );
    w.flush().await.unwrap();
    assert_eq!(read_all(&logs, &build(1)).await, b"partial");
    assert_eq!(w.len(), 7);
}

// ---- lifecycle -----------------------------------------------------------------------------

#[tokio::test]
async fn writer_resumes_open_log_after_restart() {
    let logs = store(4);
    let mut w = logs.open_writer(&build(1)).await.unwrap();
    w.append(b"first-").await.unwrap();
    w.flush().await.unwrap();
    drop(w); // simulated service restart

    let mut w = logs.open_writer(&build(1)).await.unwrap();
    assert_eq!(w.len(), 6);
    w.append(b"second").await.unwrap();
    w.close().await.unwrap();
    assert_eq!(read_all(&logs, &build(1)).await, b"first-second");
}

#[tokio::test]
async fn closed_log_rejects_new_writer() {
    let logs = store(10);
    write_all(&logs, &build(1), &[b"done"]).await;
    assert!(matches!(
        logs.open_writer(&build(1)).await,
        Err(LogError::Closed)
    ));
}

#[tokio::test]
async fn delete_removes_only_that_build() {
    let backend = MemoryStore::new();
    let logs = LogStore::new(
        backend.clone(),
        LogStoreOptions {
            segment_size: 2,
            compression_level: 1,
        },
    );
    write_all(&logs, &build(1), &[b"one-one"]).await;
    write_all(&logs, &build(10), &[b"ten-ten"]).await;

    logs.delete(&build(1)).await.unwrap();

    assert!(logs.manifest(&build(1)).await.unwrap().is_none());
    assert!(
        backend
            .list(&build(1).prefix().unwrap())
            .await
            .unwrap()
            .iter()
            .all(|k| {
                !k.as_str()
                    .starts_with(&format!("{}/", build(1).prefix().unwrap()))
            })
    );
    assert_eq!(
        read_all(&logs, &build(10)).await,
        b"ten-ten",
        "build 10 must survive deleting build 1"
    );
}

// ---- corruption is detected, never returned as data -----------------------------------------

#[tokio::test]
async fn missing_segment_is_an_error() {
    let backend = MemoryStore::new();
    let logs = LogStore::new(
        backend.clone(),
        LogStoreOptions {
            segment_size: 4,
            compression_level: 1,
        },
    );
    write_all(&logs, &build(1), &[b"abcdefgh"]).await;
    let seg = Key::new(format!("{}/seg-000001.zst", build(1).prefix().unwrap())).unwrap();
    backend.delete(&seg).await.unwrap();
    assert!(matches!(
        logs.read(&build(1), 0, 100).await,
        Err(LogError::MissingSegment(1))
    ));
}

#[tokio::test]
async fn garbage_segment_is_an_error() {
    let backend = MemoryStore::new();
    let logs = LogStore::new(
        backend.clone(),
        LogStoreOptions {
            segment_size: 4,
            compression_level: 1,
        },
    );
    write_all(&logs, &build(1), &[b"abcd"]).await;
    let seg = Key::new(format!("{}/seg-000000.zst", build(1).prefix().unwrap())).unwrap();
    backend
        .put(&seg, bytes::Bytes::from_static(b"not zstd"))
        .await
        .unwrap();
    assert!(matches!(
        logs.read(&build(1), 0, 100).await,
        Err(LogError::Compression(_))
    ));
}

// ---- cheap small flushes -------------------------------------------------------------------

#[tokio::test]
async fn small_flushes_extend_the_last_segment() {
    let logs = store(100);
    let b = build(1);
    let mut w = logs.open_writer(&b).await.unwrap();
    let mut model = Vec::new();
    for i in 0..250u32 {
        let chunk = [b'a' + u8::try_from(i % 26).unwrap()];
        model.extend_from_slice(&chunk);
        w.append(&chunk).await.unwrap();
        w.flush().await.unwrap();
        assert_eq!(read_all(&logs, &b).await, model, "after flush {i}");
    }
    let m = logs.manifest(&b).await.unwrap().unwrap();
    // 250 bytes in 100-byte segments: 3 segments, not 250.
    assert_eq!(m.segments.len(), 3);
    assert_eq!(m.segments[2].raw_len, 50);
    w.close().await.unwrap();
    assert_eq!(read_all(&logs, &b).await, model);
}

#[tokio::test]
async fn crash_after_segment_rewrite_before_manifest_keeps_old_bytes() {
    let backend = MemoryStore::new();
    let logs = LogStore::new(
        backend.clone(),
        LogStoreOptions {
            segment_size: 100,
            compression_level: 1,
        },
    );
    let b = build(1);
    let mut w = logs.open_writer(&b).await.unwrap();
    w.append(b"abc").await.unwrap();
    w.flush().await.unwrap();
    drop(w);
    // Simulate a crash after the writer rewrote segment 0 with more bytes but before the
    // manifest was updated.
    let seg = Key::new(format!("{}/seg-000000.zst", b.prefix().unwrap())).unwrap();
    let grown = zstd::stream::encode_all(&b"abcdef"[..], 1).unwrap();
    backend.put(&seg, bytes::Bytes::from(grown)).await.unwrap();
    assert_eq!(read_all(&logs, &b).await, b"abc");

    // Resume after the "restart": the log continues from the durable length.
    let mut w = logs.open_writer(&b).await.unwrap();
    assert_eq!(w.len(), 3);
    w.append(b"XYZ").await.unwrap();
    w.close().await.unwrap();
    assert_eq!(read_all(&logs, &b).await, b"abcXYZ");
}

#[tokio::test]
async fn segment_shorter_than_manifest_is_corrupt() {
    let backend = MemoryStore::new();
    let logs = LogStore::new(
        backend.clone(),
        LogStoreOptions {
            segment_size: 100,
            compression_level: 1,
        },
    );
    write_all(&logs, &build(1), &[b"abcdef"]).await;
    let seg = Key::new(format!("{}/seg-000000.zst", build(1).prefix().unwrap())).unwrap();
    let short = zstd::stream::encode_all(&b"abc"[..], 1).unwrap();
    backend.put(&seg, bytes::Bytes::from(short)).await.unwrap();
    assert!(matches!(
        logs.read(&build(1), 0, 100).await,
        Err(LogError::Corrupt(_))
    ));
}

#[tokio::test]
async fn one_large_append_with_small_segments_is_fast() {
    // Regression: each full segment used to rewrite the (growing) manifest: O(n^2).
    let logs = store(64);
    let b = build(1);
    let data: Vec<u8> = (0..1024 * 1024u32)
        .map(|i| u8::try_from(i % 251).unwrap())
        .collect();
    let started = std::time::Instant::now();
    let mut w = logs.open_writer(&b).await.unwrap();
    w.append(&data).await.unwrap();
    w.close().await.unwrap();
    assert!(
        started.elapsed() < std::time::Duration::from_secs(20),
        "took {:?}",
        started.elapsed()
    );
    assert_eq!(read_all(&logs, &b).await, data);
}
