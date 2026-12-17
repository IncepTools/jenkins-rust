//! Garbage collection of uploads that were never committed.
//!
//! An `Upload` stores its chunks and `meta.json` under the build's `uploads/` directory, but
//! nothing points at it until a `Commit` adds it to the build's manifest. If the commit never
//! comes (the build was aborted, the controller restarted, the stream was cancelled), the data
//! stays invisible forever. [`UploadGc`] finds such uploads and deletes them once they have
//! been seen unreferenced for longer than a time to live (TTL).
//!
//! Safety rules, in order of importance:
//!
//! 1. **Never delete a committed upload.** The final check and the delete run under the same
//!    per-build lock that `commit` holds while it reads upload records and writes the
//!    manifest, and the manifest is read again under that lock. A commit that wins the race
//!    keeps its upload; a commit that loses it fails with `UnknownUpload`
//!    (`FAILED_PRECONDITION`), never with a manifest that points at deleted data.
//! 2. **`meta.json` goes first.** Commit needs the record, so once it is gone no commit can
//!    reference the upload, even if deleting the chunks fails part-way.
//! 3. **When unsure, keep.** A manifest that cannot be read or parsed, keys that do not round-trip
//!    to a [`BuildRef`], and uploads whose [`crate::UploadWriter`] is still alive are skipped.
//! 4. **Age is measured by this process.** The store has no modification times, so an upload's
//!    clock starts when a sweep first sees it unreferenced. A restart resets every clock: it can
//!    only delay a deletion, never make one early.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::{Duration, Instant};

use jr_storage::{BlobStore, Key};
use tokio::sync::watch;

use crate::manifest::is_upload_id;
use crate::store::{RECORD_NAME, UPLOADS_DIR, upload_dir};
use crate::{ArtifactError, ArtifactStore, BuildRef};

/// Counter: uncommitted uploads deleted by the upload collector.
pub const METRIC_GC_UPLOADS_RECLAIMED: &str = "jr_artifacts_gc_uploads_reclaimed_total";
/// Counter: file bytes of the uncommitted uploads deleted by the upload collector (estimated
/// from the chunk count for uploads that never finished).
pub const METRIC_GC_BYTES_RECLAIMED: &str = "jr_artifacts_gc_bytes_reclaimed_total";
/// Counter: errors met by the upload collector (the affected uploads are kept).
pub const METRIC_GC_ERRORS: &str = "jr_artifacts_gc_errors_total";

/// Default time an upload must stay uncommitted before it is deleted.
pub const DEFAULT_UPLOAD_GC_TTL: Duration = Duration::from_secs(24 * 60 * 60);
/// Default time between two sweeps.
pub const DEFAULT_UPLOAD_GC_INTERVAL: Duration = Duration::from_secs(60 * 60);

/// Most uploads whose age is tracked at once. Memory stays bounded; uploads past the cap are
/// tracked by a later sweep, after earlier ones are reclaimed or committed.
const MAX_TRACKED_UPLOADS: usize = 100_000;

/// Top-level prefix of every artifact key (see `BuildRef::prefix`).
const ROOT: &str = "artifacts";

/// What one sweep did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GcReport {
    /// Uncommitted uploads deleted.
    pub uploads_reclaimed: u64,
    /// File bytes of those uploads (estimated for uploads that never finished).
    pub bytes_reclaimed: u64,
    /// Uncommitted uploads still waiting for their TTL after this sweep.
    pub uploads_pending: u64,
    /// Errors met; the affected uploads were kept.
    pub errors: u64,
}

/// An uncommitted upload that is old enough to delete, found by a scan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Candidate {
    pub(crate) id: String,
    /// Chunk keys seen under the upload directory.
    pub(crate) chunks: u64,
}

/// One build's candidates.
#[derive(Debug)]
pub(crate) struct BuildCandidates {
    pub(crate) build: BuildRef,
    pub(crate) prefix: Key,
    pub(crate) uploads: Vec<Candidate>,
}

/// Uploads seen in one build during a scan: upload id to the number of chunk keys.
#[derive(Debug, Default)]
struct BuildScan {
    uploads: BTreeMap<String, u64>,
}

/// Finds and deletes uploads that stayed uncommitted for longer than a TTL.
///
/// Keep one instance alive between sweeps: it remembers when each upload was first seen
/// unreferenced. See the module documentation for the safety rules.
pub struct UploadGc<S> {
    store: ArtifactStore<S>,
    ttl: Duration,
    /// (build prefix, upload id) to (first seen unreferenced, sweep generation last seen).
    seen: HashMap<(String, String), (Instant, u64)>,
    generation: u64,
}

impl<S> std::fmt::Debug for UploadGc<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UploadGc")
            .field("ttl", &self.ttl)
            .field("tracked", &self.seen.len())
            .finish_non_exhaustive()
    }
}

impl<S: BlobStore> UploadGc<S> {
    /// A collector for `store` that deletes uploads uncommitted for at least `ttl`.
    pub fn new(store: ArtifactStore<S>, ttl: Duration) -> Self {
        Self {
            store,
            ttl,
            seen: HashMap::new(),
            generation: 0,
        }
    }

    /// The TTL.
    pub fn ttl(&self) -> Duration {
        self.ttl
    }

    /// Runs one sweep now.
    pub async fn sweep(&mut self) -> GcReport {
        self.sweep_at(Instant::now()).await
    }

    /// Runs one sweep as if the time were `now` (for tests; `now` must not go backwards).
    pub async fn sweep_at(&mut self, now: Instant) -> GcReport {
        self.generation = self.generation.wrapping_add(1);
        let mut report = GcReport::default();
        // Job names are hex-encoded, so the first two characters of the job segment are one
        // of 256 values. Listing shard by shard keeps each listing (and its memory) smaller,
        // and each one only reads the matching part of the store.
        for shard in 0..=255u8 {
            let plan = match self.scan_shard(shard, now, &mut report).await {
                Ok(plan) => plan,
                Err(err) => {
                    tracing::warn!(error = %err, shard, "upload collector could not list a shard");
                    report.errors = report.errors.saturating_add(1);
                    // Keep the ages of this shard's uploads: they were not seen, not gone.
                    self.keep_shard(shard);
                    continue;
                }
            };
            for build in plan {
                self.reclaim(build, &mut report).await;
            }
        }
        let generation = self.generation;
        self.seen.retain(|_, (_, g)| *g == generation);
        report.uploads_pending = u64::try_from(self.seen.len()).unwrap_or(u64::MAX);
        metrics::counter!(METRIC_GC_UPLOADS_RECLAIMED).increment(report.uploads_reclaimed);
        metrics::counter!(METRIC_GC_BYTES_RECLAIMED).increment(report.bytes_reclaimed);
        metrics::counter!(METRIC_GC_ERRORS).increment(report.errors);
        report
    }

    /// Marks every tracked upload of `shard` as seen in this generation.
    fn keep_shard(&mut self, shard: u8) {
        let start = format!("{ROOT}/{shard:02x}");
        let generation = self.generation;
        for ((prefix, _), (_, g)) in &mut self.seen {
            if prefix.starts_with(&start) {
                *g = generation;
            }
        }
    }

    /// Lists one shard and returns the uncommitted uploads that are old enough, by build.
    pub(crate) async fn scan_shard(
        &mut self,
        shard: u8,
        now: Instant,
        report: &mut GcReport,
    ) -> Result<Vec<BuildCandidates>, ArtifactError> {
        let store = self.store.clone();
        let inner = store.inner();
        let shard_key = Key::new(format!("{ROOT}/{shard:02x}"))?;
        let keys = inner.timed(inner.store.list(&shard_key)).await?;

        let mut builds: BTreeMap<String, BuildScan> = BTreeMap::new();
        for key in &keys {
            let Some(rest) = key
                .as_str()
                .strip_prefix(ROOT)
                .and_then(|r| r.strip_prefix('/'))
            else {
                continue;
            };
            let segs: Vec<&str> = rest.split('/').collect();
            if let [job, number, uploads, id, file] = segs.as_slice() {
                if *uploads == UPLOADS_DIR && is_upload_id(id) {
                    let scan = builds.entry(format!("{ROOT}/{job}/{number}")).or_default();
                    let chunks = scan.uploads.entry((*id).to_owned()).or_insert(0);
                    if *file != RECORD_NAME {
                        *chunks = chunks.saturating_add(1);
                    }
                }
            }
        }

        let mut plan = Vec::new();
        for (prefix_str, scan) in builds {
            let Some((build, prefix)) = build_of(&prefix_str) else {
                // Not a key this service writes: leave it alone.
                continue;
            };
            let manifest = match inner.read_manifest(&prefix).await {
                Ok(m) => m,
                Err(err) => {
                    tracing::warn!(
                        error = %err,
                        build = %prefix,
                        "upload collector could not read a manifest; keeping the build's uploads"
                    );
                    report.errors = report.errors.saturating_add(1);
                    for id in scan.uploads.keys() {
                        self.touch(&prefix_str, id, None);
                    }
                    continue;
                }
            };
            let referenced: HashSet<&str> = manifest
                .as_ref()
                .map(|m| m.files.values().map(|e| e.upload.as_str()).collect())
                .unwrap_or_default();
            let mut uploads = Vec::new();
            for (id, chunks) in &scan.uploads {
                if referenced.contains(id.as_str()) {
                    continue;
                }
                let dir = upload_dir(&prefix, id)?;
                if inner.is_active(&dir) {
                    // Still being written here: its clock starts when the writer is gone.
                    continue;
                }
                let Some(first_seen) = self.touch(&prefix_str, id, Some(now)) else {
                    continue;
                };
                if now.saturating_duration_since(first_seen) >= self.ttl {
                    uploads.push(Candidate {
                        id: id.clone(),
                        chunks: *chunks,
                    });
                }
            }
            if !uploads.is_empty() {
                plan.push(BuildCandidates {
                    build,
                    prefix,
                    uploads,
                });
            }
        }
        Ok(plan)
    }

    /// Records that an upload was seen in this generation and returns when it was first seen.
    /// With `now = None`, only refreshes an existing entry. Returns `None` if the upload is not
    /// tracked (cap reached, or `now = None` and unknown).
    fn touch(&mut self, prefix: &str, id: &str, now: Option<Instant>) -> Option<Instant> {
        let generation = self.generation;
        let key = (prefix.to_owned(), id.to_owned());
        if let Some((first, g)) = self.seen.get_mut(&key) {
            *g = generation;
            return Some(*first);
        }
        let now = now?;
        if self.seen.len() >= MAX_TRACKED_UPLOADS {
            return None;
        }
        self.seen.insert(key, (now, generation));
        Some(now)
    }

    /// Deletes one build's candidates under the build lock, after checking again that no
    /// commit references them.
    pub(crate) async fn reclaim(&mut self, build: BuildCandidates, report: &mut GcReport) {
        let store = self.store.clone();
        let inner = store.inner();
        let lock = inner.build_lock(&build.build);
        let _guard = lock.lock().await;
        // Read again under the lock: a commit that ran since the scan is now visible, and no
        // new commit of this build can start until the deletes below are done.
        let manifest = match inner.read_manifest(&build.prefix).await {
            Ok(m) => m,
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    build = %build.prefix,
                    "upload collector could not re-read a manifest; keeping the build's uploads"
                );
                report.errors = report.errors.saturating_add(1);
                return;
            }
        };
        let referenced: HashSet<&str> = manifest
            .as_ref()
            .map(|m| m.files.values().map(|e| e.upload.as_str()).collect())
            .unwrap_or_default();
        let prefix_str = build.prefix.as_str().to_owned();
        for candidate in build.uploads {
            let key = (prefix_str.clone(), candidate.id.clone());
            if referenced.contains(candidate.id.as_str()) {
                // Committed since the scan.
                self.seen.remove(&key);
                continue;
            }
            match delete_upload(&store, &build.prefix, &candidate).await {
                Ok(Some(bytes)) => {
                    self.seen.remove(&key);
                    report.uploads_reclaimed = report.uploads_reclaimed.saturating_add(1);
                    report.bytes_reclaimed = report.bytes_reclaimed.saturating_add(bytes);
                    tracing::debug!(build = %build.prefix, upload = %candidate.id, bytes, "reclaimed an uncommitted upload");
                }
                Ok(None) => {}
                Err(err) => {
                    tracing::warn!(
                        error = %err,
                        build = %build.prefix,
                        upload = %candidate.id,
                        "upload collector could not delete an upload; retrying next sweep"
                    );
                    report.errors = report.errors.saturating_add(1);
                }
            }
        }
    }
}

/// Deletes one upload: `meta.json` first, then the chunks. Returns the file bytes reclaimed,
/// or `None` if the upload became active again (never in practice: ids are not reused). The
/// caller holds the build lock.
async fn delete_upload<S: BlobStore>(
    store: &ArtifactStore<S>,
    prefix: &Key,
    candidate: &Candidate,
) -> Result<Option<u64>, ArtifactError> {
    let inner = store.inner();
    let dir = upload_dir(prefix, &candidate.id)?;
    if inner.is_active(&dir) {
        return Ok(None);
    }
    // Size: exact from the record when it exists and parses, else estimated from the chunks
    // seen (an unfinished upload only stores full chunks).
    let estimate = candidate
        .chunks
        .saturating_mul(u64::try_from(inner.opts.chunk_bytes).unwrap_or(u64::MAX));
    let bytes = match inner.read_record(prefix, &candidate.id).await {
        Ok(Some(record)) => record.size,
        Ok(None) | Err(_) => estimate,
    };
    inner
        .timed(inner.store.delete(&dir.join(RECORD_NAME)?))
        .await?;
    inner.delete_below(&dir).await?;
    Ok(Some(bytes))
}

/// The build of a scanned prefix `artifacts/<hex job>/<number>`, if it round-trips exactly.
fn build_of(prefix: &str) -> Option<(BuildRef, Key)> {
    let rest = prefix.strip_prefix(ROOT)?.strip_prefix('/')?;
    let (job_hex, number) = rest.split_once('/')?;
    let job = String::from_utf8(unhex(job_hex)?).ok()?;
    let number: u64 = number.parse().ok()?;
    let build = BuildRef::new(job, number).ok()?;
    let key = build.prefix().ok()?;
    (key.as_str() == prefix).then_some((build, key))
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 {
        return None;
    }
    s.as_bytes()
        .chunks(2)
        .map(|pair| {
            let pair = std::str::from_utf8(pair).ok()?;
            u8::from_str_radix(pair, 16).ok()
        })
        .collect()
}

/// Runs [`UploadGc`] every `interval` until `stop` turns true. A sweep in progress is
/// abandoned at shutdown; that is safe, because every delete is idempotent and a half-deleted
/// upload has already lost its `meta.json`, so no commit can reference it.
pub async fn run_upload_gc<S: BlobStore>(
    store: ArtifactStore<S>,
    ttl: Duration,
    interval: Duration,
    mut stop: watch::Receiver<bool>,
) {
    let mut gc = UploadGc::new(store, ttl);
    let mut tick = tokio::time::interval(interval.max(Duration::from_millis(10)));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // The first tick fires at once; skip it so start-up is not slowed by a full scan.
    tick.tick().await;
    loop {
        tokio::select! {
            _ = tick.tick() => {}
            _ = stop.wait_for(|s| *s) => return,
        }
        tokio::select! {
            report = gc.sweep() => {
                if report.uploads_reclaimed > 0 || report.errors > 0 {
                    tracing::info!(
                        uploads = report.uploads_reclaimed,
                        bytes = report.bytes_reclaimed,
                        pending = report.uploads_pending,
                        errors = report.errors,
                        "upload collector sweep finished"
                    );
                }
            }
            _ = stop.wait_for(|s| *s) => return,
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use jr_storage::MemoryStore;

    use super::*;
    use crate::{ArtifactPath, ArtifactStoreOptions};

    fn build() -> BuildRef {
        BuildRef::new("folder/job", 7).unwrap()
    }

    async fn upload(store: &ArtifactStore<MemoryStore>, p: &str, bytes: &[u8]) -> String {
        let mut w = store
            .begin_upload(&build(), ArtifactPath::new(p).unwrap())
            .unwrap();
        w.write(bytes).await.unwrap();
        let id = w.id().to_owned();
        w.finish(None).await.unwrap();
        id
    }

    #[test]
    fn build_of_round_trips_only_exact_prefixes() {
        let prefix = build().prefix().unwrap();
        let (b, k) = build_of(prefix.as_str()).unwrap();
        assert_eq!(b, build());
        assert_eq!(k, prefix);
        // Upper-case hex, leading zeros, odd hex and non-numbers do not round-trip.
        for bad in [
            "artifacts/666F6C646572/7",
            "artifacts/666f6c646572/07",
            "artifacts/666f6c64657/7",
            "artifacts/666f6c646572/x",
            "artifacts/zz/7",
            "other/666f6c646572/7",
        ] {
            assert!(build_of(bad).is_none(), "{bad}");
        }
    }

    /// The scan sees the upload as old enough, then a commit adds it before the delete phase.
    /// The delete phase re-reads the manifest under the build lock and keeps it.
    #[tokio::test]
    async fn commit_between_scan_and_reclaim_keeps_the_upload() {
        let store = ArtifactStore::new(MemoryStore::new(), ArtifactStoreOptions::default());
        let id = upload(&store, "a.txt", b"hello").await;
        let mut gc = UploadGc::new(store.clone(), Duration::ZERO);
        gc.generation = 1;
        let shard = u8::from_str_radix(&build().prefix().unwrap().as_str()[10..12], 16).unwrap();
        let mut report = GcReport::default();
        let plan = gc
            .scan_shard(shard, Instant::now(), &mut report)
            .await
            .unwrap();
        assert_eq!(plan.len(), 1);
        assert_eq!(plan[0].uploads[0].id, id);

        store
            .commit(&build(), std::slice::from_ref(&id))
            .await
            .unwrap();

        for b in plan {
            gc.reclaim(b, &mut report).await;
        }
        assert_eq!(report.uploads_reclaimed, 0);
        let reader = store
            .open(&build(), &ArtifactPath::new("a.txt").unwrap())
            .await
            .unwrap();
        assert_eq!(&reader.read(0, 100).await.unwrap()[..], b"hello");
    }

    /// The reverse order: the delete phase wins, so the commit that follows fails cleanly
    /// instead of writing a manifest that points at deleted data.
    #[tokio::test]
    async fn reclaim_before_commit_makes_the_commit_fail_cleanly() {
        let store = ArtifactStore::new(MemoryStore::new(), ArtifactStoreOptions::default());
        let id = upload(&store, "a.txt", b"hello").await;
        let mut gc = UploadGc::new(store.clone(), Duration::ZERO);
        let report = gc.sweep().await;
        assert_eq!(report.uploads_reclaimed, 1);
        assert_eq!(report.bytes_reclaimed, 5);
        let err = store
            .commit(&build(), std::slice::from_ref(&id))
            .await
            .unwrap_err();
        assert!(matches!(err, ArtifactError::UnknownUpload(_)), "{err}");
        assert!(store.manifest(&build()).await.unwrap().is_none());
    }
}
