//! Local latency harness for a 1 MiB `Read`, the B5 ARTGET shape
//! (`bench/reports/2026-12-20-stock-vs-migrated-s.md`). Ignored by default; run it with
//!
//! ```text
//! cargo test --release -p jr-artifacts --test read_latency -- --ignored --nocapture
//! ```
//!
//! It starts a real server over the local filesystem backend with the default options, archives
//! one 1 MiB file, and times whole-file reads from a tonic client. With
//! `JR_ARTIFACTS_BENCH_ADDR=127.0.0.1:7421` it reads from an already running service instead (so
//! the service's CPU can be read from outside, for example with `ps -o time`), archiving the file
//! there first. Numbers are local and machine-specific: they compare before and after on one
//! machine, not with the benchmark VM.

// Test failures report by panicking.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::unnecessary_wraps
)]

use std::time::{Duration, Instant};

use jr_artifacts::{ArtifactServiceConfig, ArtifactStore, ArtifactStoreOptions, ArtifactsService};
use jr_proto::artifacts::v1 as pb;
use jr_storage::LocalFsStore;
use pb::artifact_service_client::ArtifactServiceClient;
use pb::upload_request::Msg;
use sha2::{Digest, Sha256};
use tonic::transport::Channel;

const SIZE: usize = 1024 * 1024;
const WARMUP: usize = 100;
const READS: usize = 1000;

fn build() -> Option<pb::BuildRef> {
    Some(pb::BuildRef {
        job: "bench/read-latency".into(),
        number: u64::from(std::process::id()),
    })
}

/// Deterministic, incompressible-looking bytes (xorshift), so no layer can shortcut them.
fn payload(size: usize) -> Vec<u8> {
    let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
    (0..size)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x.to_le_bytes()[0]
        })
        .collect()
}

async fn client() -> (ArtifactServiceClient<Channel>, Option<tempfile::TempDir>) {
    if let Ok(addr) = std::env::var("JR_ARTIFACTS_BENCH_ADDR") {
        let c = ArtifactServiceClient::connect(format!("http://{addr}"))
            .await
            .unwrap()
            .max_decoding_message_size(8 * 1024 * 1024);
        return (c, None);
    }
    let dir = tempfile::tempdir().unwrap();
    let store = ArtifactStore::new(
        LocalFsStore::open(dir.path()).await.unwrap(),
        ArtifactStoreOptions::default(),
    );
    let service = ArtifactsService::new(
        store,
        ArtifactServiceConfig::default(),
        jr_artifacts::TokenKey::new(&[7; 32]).unwrap(),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(jr_artifacts::serve(
        listener,
        service,
        jr_artifacts::ServeOptions::default(),
        std::future::pending(),
    ));
    let c = ArtifactServiceClient::connect(format!("http://{addr}"))
        .await
        .unwrap()
        .max_decoding_message_size(8 * 1024 * 1024);
    (c, Some(dir))
}

async fn archive(c: &mut ArtifactServiceClient<Channel>, path: &str, data: &[u8]) {
    let token = c
        .begin_archive(pb::BeginArchiveRequest { build: build() })
        .await
        .unwrap()
        .into_inner()
        .write_token;
    let mut msgs = vec![pb::UploadRequest {
        msg: Some(Msg::Header(pb::UploadHeader {
            write_token: token,
            path: path.into(),
        })),
    }];
    for piece in data.chunks(256 * 1024) {
        msgs.push(pb::UploadRequest {
            msg: Some(Msg::Data(piece.to_vec())),
        });
    }
    let up = c
        .upload(tokio_stream::iter(msgs))
        .await
        .unwrap()
        .into_inner();
    c.commit(pb::CommitRequest {
        build: build(),
        upload_ids: vec![up.upload_id],
    })
    .await
    .unwrap();
}

async fn read_once(c: &mut ArtifactServiceClient<Channel>) -> (Duration, Vec<u8>) {
    read_range(c, "a-1.bin", 0, 0).await
}

async fn read_range(
    c: &mut ArtifactServiceClient<Channel>,
    path: &str,
    offset: u64,
    limit: u64,
) -> (Duration, Vec<u8>) {
    let start = Instant::now();
    let mut stream = c
        .read(pb::ReadRequest {
            build: build(),
            path: path.into(),
            offset,
            limit,
        })
        .await
        .unwrap()
        .into_inner();
    let mut out = Vec::new();
    while let Some(m) = stream.message().await.unwrap() {
        out.extend_from_slice(&m.data);
    }
    (start.elapsed(), out)
}

fn pct(sorted: &[Duration], p: f64) -> f64 {
    let i = ((sorted.len() as f64 - 1.0) * p).round() as usize;
    sorted[i].as_secs_f64() * 1000.0
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "local benchmark; run with --ignored --nocapture"]
async fn one_mib_read_latency() {
    let (mut c, _dir) = client().await;
    let data = payload(SIZE);
    let want = Sha256::digest(&data);
    archive(&mut c, "a-1.bin", &data).await;
    for _ in 0..WARMUP {
        let (_, got) = read_once(&mut c).await;
        assert_eq!(Sha256::digest(&got), want);
    }
    let mut times = Vec::with_capacity(READS);
    let all = Instant::now();
    for _ in 0..READS {
        let (t, got) = read_once(&mut c).await;
        assert_eq!(got.len(), SIZE);
        times.push(t);
    }
    let wall = all.elapsed();
    times.sort();
    println!(
        "jr-artifacts 1 MiB Read, {READS} sequential reads: p50 {:.3} ms, p90 {:.3} ms, p99 {:.3} ms, max {:.3} ms, {:.0} MiB/s",
        pct(&times, 0.50),
        pct(&times, 0.90),
        pct(&times, 0.99),
        pct(&times, 1.0),
        READS as f64 / wall.as_secs_f64()
    );
}

/// A 32 MiB file read the way the Java adapter reads it: one `Read` per window. With the default
/// 4 MiB chunks, a 1 MiB window makes the service fetch and verify each chunk four times.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "local benchmark; run with --ignored --nocapture"]
async fn large_file_read_in_windows() {
    const LARGE: usize = 32 * 1024 * 1024;
    let (mut c, _dir) = client().await;
    let data = payload(LARGE);
    archive(&mut c, "large.bin", &data).await;
    for window in [1024 * 1024_usize, 4 * 1024 * 1024] {
        let mut times = Vec::new();
        for round in 0..12 {
            let started = Instant::now();
            let mut got = Vec::with_capacity(LARGE);
            let mut offset = 0;
            while offset < LARGE {
                let (_, part) = read_range(&mut c, "large.bin", offset as u64, window as u64).await;
                offset += part.len();
                got.extend_from_slice(&part);
            }
            assert_eq!(got.len(), LARGE);
            if round >= 2 {
                times.push(started.elapsed());
            }
        }
        times.sort();
        println!(
            "jr-artifacts 32 MiB file in {} MiB windows: p50 {:.1} ms",
            window / (1024 * 1024),
            pct(&times, 0.5)
        );
    }
}
