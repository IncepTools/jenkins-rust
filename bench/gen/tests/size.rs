//! The size estimate against real generations of scaled-down M and L presets, and the rules
//! that keep M and L within their disk budgets (short logs and no artifacts on old builds).
//!
//! The full presets are never written here: their budgets are checked on the estimate (unit
//! tests in `src/size.rs`), and these tests check that the estimate matches what the generator
//! really writes at a small scale.

// Test failures report by panicking.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::cast_precision_loss
)]

use std::fs;
use std::path::Path;

use jr_bench_gen::size::blocks;
use jr_bench_gen::{LogShape, Preset, SizeEstimate, Spec, estimate, generate};
use sha2::{Digest, Sha256};

/// What is really on disk under `root`, measured with the same disk model as the estimate,
/// plus a digest of every path and content (for determinism checks).
fn measure(root: &Path) -> (SizeEstimate, Vec<u8>) {
    fn walk(dir: &Path, m: &mut SizeEstimate, entries: &mut Vec<(String, Vec<u8>)>) {
        m.dirs += 1;
        m.disk_bytes += blocks(1);
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, m, entries);
            } else {
                let bytes = fs::read(&path).unwrap();
                let len = bytes.len() as u64;
                m.files += 1;
                m.bytes += len;
                m.disk_bytes += blocks(len);
                entries.push((
                    path.to_string_lossy().into_owned(),
                    Sha256::digest(&bytes).to_vec(),
                ));
            }
        }
    }
    let mut m = SizeEstimate::default();
    let mut entries = Vec::new();
    walk(root, &mut m, &mut entries);
    entries.sort();
    let mut h = Sha256::new();
    for (path, digest) in entries {
        let rel = path
            .strip_prefix(&*root.to_string_lossy())
            .unwrap_or(&path)
            .to_owned();
        h.update(rel.as_bytes());
        h.update(digest);
    }
    (m, h.finalize().to_vec())
}

fn generate_and_measure(spec: &Spec, seed: u64) -> (SizeEstimate, Vec<u8>) {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    generate(spec, seed, &home).unwrap();
    measure(&home)
}

/// `preset` with its jobs, folders and fingerprints divided by `div`; per-build settings (builds
/// per job, log and artifact sizes, the newest-build rules) are kept as they are.
fn scaled(preset: Preset, div: u32) -> Spec {
    let mut s = Spec::preset(preset);
    s.jobs = (s.jobs / div).max(1);
    s.folders = (s.folders / div).max(1);
    s.fingerprints = (s.fingerprints / u64::from(div)).max(1);
    s
}

/// Fails unless `actual` is within `pct` percent of `expected`.
fn close(what: &str, expected: u64, actual: u64, pct: f64) {
    let diff = (expected as f64 - actual as f64).abs() / (actual as f64).max(1.0) * 100.0;
    assert!(
        diff <= pct,
        "{what}: estimated {expected}, generated {actual} ({diff:.2}% off, allowed {pct}%)"
    );
}

/// Compares the estimate with a real generation: counts within `count_pct` percent, bytes
/// within `size_pct`. Log sizes are random per build and a scaled run has few full-size logs,
/// so bytes vary more than counts.
fn check(spec: &Spec, count_pct: f64, size_pct: f64) {
    let est = estimate(spec);
    let (real, _) = generate_and_measure(spec, 1);
    let name = format!("{spec:?}");
    close(
        &format!("files of {name}"),
        est.files,
        real.files,
        count_pct,
    );
    close(&format!("dirs of {name}"), est.dirs, real.dirs, count_pct);
    close(&format!("bytes of {name}"), est.bytes, real.bytes, size_pct);
    close(
        &format!("disk of {name}"),
        est.disk_bytes,
        real.disk_bytes,
        size_pct,
    );
}

/// With all jobs of one kind the split is not random, so the estimate must be close.
#[test]
fn estimate_matches_scaled_medium() {
    for pipeline_percent in [100, 0] {
        let mut spec = scaled(Preset::Medium, 400);
        spec.pipeline_percent = pipeline_percent;
        check(&spec, 1.0, 5.0);
    }
}

#[test]
fn estimate_matches_scaled_large() {
    for pipeline_percent in [100, 0] {
        let mut spec = scaled(Preset::Large, 1_000);
        spec.pipeline_percent = pipeline_percent;
        check(&spec, 1.0, 5.0);
    }
}

/// The other log shapes have no console notes; the estimate accounts for that.
#[test]
fn estimate_matches_other_log_shapes() {
    for shape in [LogShape::Plain, LogShape::Ansi] {
        let mut spec = scaled(Preset::Large, 1_000);
        spec.pipeline_percent = 100;
        spec.log_shape = shape;
        check(&spec, 1.0, 5.0);
    }
}

/// S as it was (every build full), scaled: the estimate also holds without the newest-build
/// rules. The mixed Pipeline/freestyle split is random per job, hence the wider margin.
#[test]
fn estimate_matches_scaled_small_with_the_default_mix() {
    let mut spec = scaled(Preset::Small, 10);
    spec.artifact_bytes = 4 * 1024;
    check(&spec, 10.0, 10.0);
}

#[test]
fn scaled_presets_are_deterministic() {
    let spec = scaled(Preset::Medium, 1_000);
    let (_, a) = generate_and_measure(&spec, 9);
    let (_, b) = generate_and_measure(&spec, 9);
    let (_, c) = generate_and_measure(&spec, 10);
    assert_eq!(a, b);
    assert_ne!(a, c);
}

/// Old builds get short logs and no `archive/`; the newest keep both.
#[test]
fn old_builds_get_short_logs_and_no_artifacts() {
    let mut spec = Spec::preset(Preset::Tiny);
    spec.jobs = 3;
    spec.folders = 0;
    spec.builds_per_job = 6;
    spec.avg_log_bytes = 64 * 1024;
    spec.full_log_builds = Some(2);
    spec.old_log_bytes = 1024;
    spec.artifacts_per_build = 2;
    spec.artifact_builds = Some(1);
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let summary = generate(&spec, 4, &home).unwrap();
    assert_eq!(summary.builds, 18);
    assert_eq!(summary.artifacts, 3 * 2);
    for job in 1..=3 {
        let builds = home.join(format!("jobs/job-{job:05}/builds"));
        for n in 1..=6u32 {
            let b = builds.join(n.to_string());
            let log = fs::metadata(b.join("log")).unwrap().len();
            if n >= 5 {
                assert!(log >= 32 * 1024, "job {job} build {n}: {log}");
            } else {
                assert!(log < 8 * 1024, "job {job} build {n}: {log}");
            }
            assert_eq!(b.join("archive").exists(), n == 6, "job {job} build {n}");
        }
    }
}
