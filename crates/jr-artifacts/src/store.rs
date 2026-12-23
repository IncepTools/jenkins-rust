use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::{Arc, Mutex as StdMutex, PoisonError, Weak};
use std::time::Duration;

use bytes::Bytes;
use jr_storage::{BlobStore, Key};
use tokio::sync::Mutex;

use crate::digest::{FileHasher, sha256};
use crate::manifest::{UPLOAD_FORMAT, hex, is_upload_id};
use crate::{
    ArtifactError, ArtifactPath, BuildRef, FileEntry, ListPage, MANIFEST_FORMAT, Manifest,
    StatInfo, UploadRecord,
};

const MANIFEST_NAME: &str = "manifest.json";
pub(crate) const UPLOADS_DIR: &str = "uploads";
pub(crate) const RECORD_NAME: &str = "meta.json";

/// Limits and timeouts of an [`ArtifactStore`]. Zero values are raised to 1.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtifactStoreOptions {
    /// Bytes per stored chunk. Memory per running upload is about this much.
    pub chunk_bytes: usize,
    /// Largest file accepted.
    pub max_file_bytes: u64,
    /// Most files one build's manifest may list.
    pub max_files_per_build: usize,
    /// Most uploads one commit may name.
    pub max_commit_uploads: usize,
    /// Timeout for each storage call.
    pub storage_timeout: Duration,
}

impl Default for ArtifactStoreOptions {
    fn default() -> Self {
        Self {
            chunk_bytes: 4 * 1024 * 1024,
            max_file_bytes: 8 * 1024 * 1024 * 1024,
            max_files_per_build: 100_000,
            max_commit_uploads: 10_000,
            storage_timeout: Duration::from_secs(30),
        }
    }
}

impl ArtifactStoreOptions {
    fn normalised(mut self) -> Self {
        self.chunk_bytes = self.chunk_bytes.max(1);
        self.max_file_bytes = self.max_file_bytes.max(1);
        self.max_files_per_build = self.max_files_per_build.max(1);
        self.max_commit_uploads = self.max_commit_uploads.max(1);
        self.storage_timeout = self.storage_timeout.max(Duration::from_millis(1));
        self
    }
}

/// Summary returned by [`ArtifactStore::commit`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommitSummary {
    /// Files in the archive after the commit.
    pub file_count: u64,
    /// Total bytes of those files.
    pub total_bytes: u64,
}

/// Artifact storage on a [`BlobStore`]. Cheap to clone; clones share state.
///
/// Write order (R8): an upload writes its chunks, then its `meta.json`; a commit then writes
/// the build's `manifest.json`, which is what makes files visible. Each `put` is atomic in the
/// store, so a crash leaves at most unreferenced uploads, never a manifest that points at
/// missing data.
pub struct ArtifactStore<S> {
    inner: Arc<Inner<S>>,
}

impl<S> Clone for ArtifactStore<S> {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
        }
    }
}

impl<S> std::fmt::Debug for ArtifactStore<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ArtifactStore")
            .field("options", &self.inner.opts)
            .finish_non_exhaustive()
    }
}

pub(crate) struct Inner<S> {
    pub(crate) store: S,
    pub(crate) opts: ArtifactStoreOptions,
    /// One lock per build while a commit, delete or garbage collection runs, so concurrent
    /// commits of one build never lose each other's files, and the upload collector never
    /// deletes an upload that a commit is adding. Entries die with their last user.
    locks: StdMutex<HashMap<BuildRef, Weak<Mutex<()>>>>,
    /// Storage directories of uploads whose [`UploadWriter`] is still alive in this process.
    /// The upload collector never touches them.
    active: Arc<StdMutex<HashSet<String>>>,
}

/// Marks an upload directory as active for as long as its [`UploadWriter`] lives.
struct ActiveUpload {
    set: Arc<StdMutex<HashSet<String>>>,
    dir: String,
}

impl ActiveUpload {
    fn new(set: &Arc<StdMutex<HashSet<String>>>, dir: &Key) -> Self {
        let dir = dir.as_str().to_owned();
        set.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(dir.clone());
        Self {
            set: Arc::clone(set),
            dir,
        }
    }
}

impl Drop for ActiveUpload {
    fn drop(&mut self) {
        self.set
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.dir);
    }
}

impl<S: BlobStore> Inner<S> {
    pub(crate) async fn timed<T>(
        &self,
        fut: impl Future<Output = Result<T, jr_storage::StorageError>>,
    ) -> Result<T, ArtifactError> {
        match tokio::time::timeout(self.opts.storage_timeout, fut).await {
            Ok(r) => r.map_err(ArtifactError::from),
            Err(_) => Err(ArtifactError::Timeout(self.opts.storage_timeout)),
        }
    }

    pub(crate) fn build_lock(&self, build: &BuildRef) -> Arc<Mutex<()>> {
        let mut locks = self.locks.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(lock) = locks.get(build).and_then(Weak::upgrade) {
            return lock;
        }
        locks.retain(|_, w| w.strong_count() > 0);
        let lock = Arc::new(Mutex::new(()));
        locks.insert(build.clone(), Arc::downgrade(&lock));
        lock
    }

    pub(crate) async fn read_manifest(
        &self,
        prefix: &Key,
    ) -> Result<Option<Manifest>, ArtifactError> {
        let Some(data) = self
            .timed(self.store.get(&prefix.join(MANIFEST_NAME)?))
            .await?
        else {
            return Ok(None);
        };
        let manifest = tokio::task::spawn_blocking(move || {
            let m: Manifest = serde_json::from_slice(&data)?;
            m.validate()?;
            Ok::<_, ArtifactError>(m)
        })
        .await??;
        Ok(Some(manifest))
    }

    async fn write_manifest(&self, prefix: &Key, manifest: Manifest) -> Result<(), ArtifactError> {
        let data = tokio::task::spawn_blocking(move || serde_json::to_vec(&manifest)).await??;
        self.timed(
            self.store
                .put(&prefix.join(MANIFEST_NAME)?, Bytes::from(data)),
        )
        .await
    }

    pub(crate) async fn read_record(
        &self,
        prefix: &Key,
        upload: &str,
    ) -> Result<Option<UploadRecord>, ArtifactError> {
        let key = upload_dir(prefix, upload)?.join(RECORD_NAME)?;
        let Some(data) = self.timed(self.store.get(&key)).await? else {
            return Ok(None);
        };
        let record: UploadRecord = serde_json::from_slice(&data)?;
        record.validate()?;
        Ok(Some(record))
    }

    /// Whether an [`UploadWriter`] for the upload directory `dir` is alive in this process.
    pub(crate) fn is_active(&self, dir: &Key) -> bool {
        self.active
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(dir.as_str())
    }

    /// Deletes every key strictly below `dir`.
    pub(crate) async fn delete_below(&self, dir: &Key) -> Result<(), ArtifactError> {
        for key in self.timed(self.store.list(dir)).await? {
            // Exact-prefix check: `.../1` must not delete `.../10`.
            let inside = key
                .as_str()
                .strip_prefix(dir.as_str())
                .is_some_and(|r| r.starts_with('/'));
            if inside {
                self.timed(self.store.delete(&key)).await?;
            }
        }
        Ok(())
    }
}

pub(crate) fn upload_dir(prefix: &Key, upload: &str) -> Result<Key, ArtifactError> {
    if !is_upload_id(upload) {
        return Err(ArtifactError::InvalidUploadId);
    }
    Ok(prefix.join(UPLOADS_DIR)?.join(upload)?)
}

fn chunk_key(dir: &Key, index: u32) -> Result<Key, ArtifactError> {
    Ok(dir.join(&format!("c-{index:06}"))?)
}

fn new_upload_id() -> Result<String, ArtifactError> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes)
        .map_err(|e| ArtifactError::Corrupt(format!("cannot generate an upload id: {e}")))?;
    Ok(hex(&bytes))
}

impl<S: BlobStore> ArtifactStore<S> {
    /// Creates a store on `store`.
    pub fn new(store: S, options: ArtifactStoreOptions) -> Self {
        Self {
            inner: Arc::new(Inner {
                store,
                opts: options.normalised(),
                locks: StdMutex::new(HashMap::new()),
                active: Arc::new(StdMutex::new(HashSet::new())),
            }),
        }
    }

    /// The effective (normalised) options.
    pub fn options(&self) -> &ArtifactStoreOptions {
        &self.inner.opts
    }

    pub(crate) fn inner(&self) -> &Inner<S> {
        &self.inner
    }

    /// Checks that storage answers (for readiness).
    pub async fn check(&self) -> Result<(), ArtifactError> {
        let key = Key::new("artifacts/health-probe")?;
        self.inner.timed(self.inner.store.get(&key)).await?;
        Ok(())
    }

    /// Starts an upload of one file for `build`. Nothing is visible until [`Self::commit`].
    pub fn begin_upload(
        &self,
        build: &BuildRef,
        path: ArtifactPath,
    ) -> Result<UploadWriter<S>, ArtifactError> {
        let id = new_upload_id()?;
        let dir = upload_dir(&build.prefix()?, &id)?;
        Ok(UploadWriter {
            _active: ActiveUpload::new(&self.inner.active, &dir),
            inner: Arc::clone(&self.inner),
            dir,
            id,
            path,
            buf: Vec::new(),
            chunks: Vec::new(),
            hasher: Some(FileHasher::default()),
            size: 0,
        })
    }

    /// Adds the named uploads to the build's manifest, replacing files at the same paths, and
    /// writes the manifest in one atomic `put`. Replaced uploads are then deleted.
    pub async fn commit(
        &self,
        build: &BuildRef,
        uploads: &[String],
    ) -> Result<CommitSummary, ArtifactError> {
        let opts = &self.inner.opts;
        if uploads.len() > opts.max_commit_uploads {
            return Err(ArtifactError::Limit(format!(
                "a commit names {} uploads; at most {} are allowed",
                uploads.len(),
                opts.max_commit_uploads
            )));
        }
        if !uploads.iter().all(|u| is_upload_id(u)) {
            return Err(ArtifactError::InvalidUploadId);
        }
        let prefix = build.prefix()?;
        let lock = self.inner.build_lock(build);
        let _guard = lock.lock().await;

        let mut manifest = self.inner.read_manifest(&prefix).await?.unwrap_or_default();
        let mut replaced = Vec::new();
        for upload in uploads {
            let record = self
                .inner
                .read_record(&prefix, upload)
                .await?
                .ok_or_else(|| ArtifactError::UnknownUpload(upload.clone()))?;
            let path = ArtifactPath::new(record.path.as_str())
                .map_err(|_| ArtifactError::Corrupt(format!("upload {upload} has a bad path")))?;
            let entry = FileEntry {
                upload: upload.clone(),
                size: record.size,
                sha256: record.sha256,
            };
            if let Some(old) = manifest.files.insert(path.as_str().to_owned(), entry) {
                if old.upload != *upload {
                    replaced.push(old.upload);
                }
            }
        }
        if manifest.files.len() > opts.max_files_per_build {
            return Err(ArtifactError::Limit(format!(
                "the archive would hold {} files; at most {} are allowed",
                manifest.files.len(),
                opts.max_files_per_build
            )));
        }
        let summary = CommitSummary {
            file_count: u64::try_from(manifest.files.len()).unwrap_or(u64::MAX),
            total_bytes: manifest.total_bytes(),
        };
        let referenced: HashSet<String> = if replaced.is_empty() {
            HashSet::new()
        } else {
            manifest.files.values().map(|e| e.upload.clone()).collect()
        };
        manifest.format = MANIFEST_FORMAT;
        self.inner.write_manifest(&prefix, manifest).await?;

        // The manifest no longer points at replaced uploads; deleting them is only cleanup.
        for old in replaced.iter().filter(|u| !referenced.contains(*u)) {
            let result = match upload_dir(&prefix, old) {
                Ok(dir) => self.inner.delete_below(&dir).await,
                Err(e) => Err(e),
            };
            if let Err(err) = result {
                tracing::warn!(error = %err, "could not delete a replaced upload; it stays orphaned");
            }
        }
        Ok(summary)
    }

    /// The build's committed manifest, or `None` if it has no archive.
    pub async fn manifest(&self, build: &BuildRef) -> Result<Option<Manifest>, ArtifactError> {
        self.inner.read_manifest(&build.prefix()?).await
    }

    /// Describes `path` (`None` is the root).
    pub async fn stat(
        &self,
        build: &BuildRef,
        path: Option<&ArtifactPath>,
    ) -> Result<StatInfo, ArtifactError> {
        Ok(match self.manifest(build).await? {
            Some(m) => m.stat(path),
            None => StatInfo {
                archived: false,
                kind: None,
                size: 0,
                sha256: None,
            },
        })
    }

    /// Lists `dir` (`None` is the root); see [`Manifest::list`].
    pub async fn list(
        &self,
        build: &BuildRef,
        dir: Option<&ArtifactPath>,
        page_token: &str,
        limit: usize,
        recursive: bool,
    ) -> Result<ListPage, ArtifactError> {
        Ok(match self.manifest(build).await? {
            Some(m) => m.list(dir, page_token, limit, recursive),
            None => ListPage::default(),
        })
    }

    /// Opens a committed file for reading. Checks that its upload record matches the manifest.
    pub async fn open(
        &self,
        build: &BuildRef,
        path: &ArtifactPath,
    ) -> Result<FileReader<S>, ArtifactError> {
        let prefix = build.prefix()?;
        let manifest = self
            .inner
            .read_manifest(&prefix)
            .await?
            .ok_or_else(|| ArtifactError::NotFound("the build has no archive".into()))?;
        let entry = manifest
            .files
            .get(path.as_str())
            .ok_or_else(|| ArtifactError::NotFound(format!("no file {:?}", path.as_str())))?;
        let record = self
            .inner
            .read_record(&prefix, &entry.upload)
            .await?
            .ok_or_else(|| {
                ArtifactError::Corrupt(format!("record of {:?} is missing", path.as_str()))
            })?;
        if record.size != entry.size
            || record.sha256 != entry.sha256
            || record.path != path.as_str()
        {
            return Err(ArtifactError::Corrupt(format!(
                "record of {:?} does not match the manifest",
                path.as_str()
            )));
        }
        Ok(FileReader {
            inner: Arc::clone(&self.inner),
            dir: upload_dir(&prefix, &entry.upload)?,
            path: path.clone(),
            record,
        })
    }

    /// Deletes every artifact of `build`, committed or not. The manifest goes first, so a
    /// crash part-way leaves only invisible data, which the next delete removes.
    pub async fn delete(&self, build: &BuildRef) -> Result<(), ArtifactError> {
        let prefix = build.prefix()?;
        let lock = self.inner.build_lock(build);
        let _guard = lock.lock().await;
        self.inner
            .timed(self.inner.store.delete(&prefix.join(MANIFEST_NAME)?))
            .await?;
        self.inner.delete_below(&prefix).await
    }
}

/// Writes one file as fixed-size chunks, hashing as it goes. Created by
/// [`ArtifactStore::begin_upload`].
///
/// If it is dropped without [`Self::finish`] or [`Self::abort`] (a cancelled stream), its
/// chunks stay in storage, invisible, until the build is deleted or the upload collector
/// ([`crate::UploadGc`]) reclaims them. While the writer lives, the collector leaves it alone.
pub struct UploadWriter<S> {
    /// Keeps the upload out of garbage collection while the writer lives.
    _active: ActiveUpload,
    inner: Arc<Inner<S>>,
    dir: Key,
    id: String,
    path: ArtifactPath,
    buf: Vec<u8>,
    chunks: Vec<String>,
    /// `None` only while a chunk is being hashed on the blocking pool.
    hasher: Option<FileHasher>,
    size: u64,
}

impl<S> std::fmt::Debug for UploadWriter<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UploadWriter")
            .field("id", &self.id)
            .field("path", &self.path)
            .field("size", &self.size)
            .finish_non_exhaustive()
    }
}

impl<S: BlobStore> UploadWriter<S> {
    /// The upload's id, for [`ArtifactStore::commit`].
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Bytes received so far.
    pub fn size(&self) -> u64 {
        self.size
    }

    /// Appends `data`, storing every chunk that fills up.
    pub async fn write(&mut self, mut data: &[u8]) -> Result<(), ArtifactError> {
        let max = self.inner.opts.max_file_bytes;
        let len = u64::try_from(data.len()).unwrap_or(u64::MAX);
        if self.size.saturating_add(len) > max {
            return Err(ArtifactError::Limit(format!(
                "file is larger than the maximum of {max} bytes"
            )));
        }
        let chunk = self.inner.opts.chunk_bytes;
        while !data.is_empty() {
            let room = chunk.saturating_sub(self.buf.len());
            let (head, rest) = data.split_at(room.min(data.len()));
            self.buf.extend_from_slice(head);
            data = rest;
            if self.buf.len() >= chunk {
                self.flush_chunk().await?;
            }
        }
        self.size = self.size.saturating_add(len);
        Ok(())
    }

    async fn flush_chunk(&mut self) -> Result<(), ArtifactError> {
        let data = std::mem::take(&mut self.buf);
        let mut hasher = self.hasher.take().unwrap_or_default();
        // Hashing is CPU work: off the async runtime (R6).
        let (data, hasher, digest) = tokio::task::spawn_blocking(move || {
            hasher.update(&data);
            let digest = sha256(&data);
            (data, hasher, digest)
        })
        .await?;
        self.hasher = Some(hasher);
        let index = u32::try_from(self.chunks.len())
            .map_err(|_| ArtifactError::Limit("file has too many chunks".into()))?;
        let key = chunk_key(&self.dir, index)?;
        self.inner
            .timed(self.inner.store.put(&key, Bytes::from(data)))
            .await?;
        self.chunks.push(hex(&digest));
        Ok(())
    }

    /// Stores the last chunk and the upload record. If `expected` is given and does not match
    /// the SHA-256 of the received bytes, the upload is deleted and
    /// [`ArtifactError::UploadHashMismatch`] returned.
    pub async fn finish(
        mut self,
        expected: Option<[u8; 32]>,
    ) -> Result<UploadRecord, ArtifactError> {
        if !self.buf.is_empty() {
            if let Err(err) = self.flush_chunk().await {
                self.abort().await;
                return Err(err);
            }
        }
        let digest = self.hasher.take().unwrap_or_default().finish();
        if expected.is_some_and(|e| e.as_slice() != digest.as_slice()) {
            self.abort().await;
            return Err(ArtifactError::UploadHashMismatch);
        }
        let record = UploadRecord {
            format: UPLOAD_FORMAT,
            path: self.path.as_str().to_owned(),
            size: self.size,
            sha256: hex(&digest),
            chunk_bytes: u64::try_from(self.inner.opts.chunk_bytes).unwrap_or(u64::MAX),
            chunks: std::mem::take(&mut self.chunks),
        };
        let data = serde_json::to_vec(&record)?;
        let key = self.dir.join(RECORD_NAME)?;
        if let Err(err) = self
            .inner
            .timed(self.inner.store.put(&key, Bytes::from(data)))
            .await
        {
            self.abort().await;
            return Err(err);
        }
        Ok(record)
    }

    /// Deletes what was stored so far. Best effort: failures are logged.
    pub async fn abort(self) {
        if let Err(err) = self.inner.delete_below(&self.dir).await {
            tracing::warn!(error = %err, "could not delete an aborted upload; it stays orphaned");
        }
    }
}

/// Reads one committed file chunk by chunk, verifying each chunk's SHA-256.
pub struct FileReader<S> {
    inner: Arc<Inner<S>>,
    dir: Key,
    path: ArtifactPath,
    record: UploadRecord,
}

impl<S> std::fmt::Debug for FileReader<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FileReader")
            .field("path", &self.path)
            .field("size", &self.record.size)
            .finish_non_exhaustive()
    }
}

impl<S: BlobStore> FileReader<S> {
    /// File size in bytes.
    pub fn size(&self) -> u64 {
        self.record.size
    }

    /// SHA-256 of the whole file, lowercase hex.
    pub fn sha256(&self) -> &str {
        &self.record.sha256
    }

    /// Bytes per chunk.
    pub fn chunk_bytes(&self) -> u64 {
        self.record.chunk_bytes
    }

    /// Reads chunk `index`, checking its length and SHA-256.
    pub async fn read_chunk(&self, index: u32) -> Result<Bytes, ArtifactError> {
        let expected = self
            .record
            .chunks
            .get(usize::try_from(index).unwrap_or(usize::MAX))
            .ok_or_else(|| ArtifactError::NotFound(format!("chunk {index} is past the end")))?
            .clone();
        let start = u64::from(index).saturating_mul(self.record.chunk_bytes);
        let len = self
            .record
            .size
            .saturating_sub(start)
            .min(self.record.chunk_bytes);
        let data = self
            .inner
            .timed(self.inner.store.get(&chunk_key(&self.dir, index)?))
            .await?
            .ok_or_else(|| {
                ArtifactError::Corrupt(format!(
                    "chunk {index} of {:?} is missing",
                    self.path.as_str()
                ))
            })?;
        if u64::try_from(data.len()).ok() != Some(len) {
            return Err(ArtifactError::Corrupt(format!(
                "chunk {index} of {:?} has {} bytes, expected {len}",
                self.path.as_str(),
                data.len()
            )));
        }
        let (data, actual) = tokio::task::spawn_blocking(move || {
            let digest = hex(&sha256(&data));
            (data, digest)
        })
        .await?;
        if actual != expected {
            metrics::counter!(crate::METRIC_HASH_MISMATCHES).increment(1);
            return Err(ArtifactError::HashMismatch {
                path: self.path.as_str().to_owned(),
                chunk: index,
            });
        }
        Ok(data)
    }

    /// Reads up to `limit` bytes from `offset` (fewer at the end of the file).
    pub async fn read(&self, offset: u64, limit: usize) -> Result<Bytes, ArtifactError> {
        let end = offset
            .saturating_add(u64::try_from(limit).unwrap_or(u64::MAX))
            .min(self.record.size);
        let mut out = Vec::new();
        let mut pos = offset;
        while pos < end {
            let (index, data) = self.chunk_at(pos).await?;
            let chunk_start = u64::from(index).saturating_mul(self.record.chunk_bytes);
            let from = usize::try_from(pos.saturating_sub(chunk_start))
                .map_err(|_| ArtifactError::Limit("offset too large".into()))?;
            let to = usize::try_from(end.saturating_sub(chunk_start))
                .unwrap_or(usize::MAX)
                .min(data.len());
            let part = data
                .get(from..to)
                .ok_or_else(|| ArtifactError::Corrupt("chunk shorter than recorded".into()))?;
            if part.is_empty() {
                return Err(ArtifactError::Corrupt("chunk shorter than recorded".into()));
            }
            out.extend_from_slice(part);
            pos = pos.saturating_add(u64::try_from(part.len()).unwrap_or(u64::MAX));
        }
        Ok(Bytes::from(out))
    }

    /// The chunk holding byte `pos`, with its index.
    pub(crate) async fn chunk_at(&self, pos: u64) -> Result<(u32, Bytes), ArtifactError> {
        let index = u32::try_from(pos / self.record.chunk_bytes)
            .map_err(|_| ArtifactError::Limit("offset too large".into()))?;
        Ok((index, self.read_chunk(index).await?))
    }
}
