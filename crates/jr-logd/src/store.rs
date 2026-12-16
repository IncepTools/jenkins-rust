use std::sync::Arc;

use bytes::Bytes;
use jr_storage::{BlobStore, Key};

use crate::{BuildRef, LogError, MANIFEST_FORMAT, Manifest, SegmentInfo};

const MANIFEST_NAME: &str = "manifest.json";

/// Tuning options for [`LogStore`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LogStoreOptions {
    /// Uncompressed bytes per segment. Smaller segments mean faster random reads and more
    /// objects. Values below 1 are treated as 1.
    pub segment_size: usize,
    /// zstd compression level (1 = fastest, 19 = smallest; 3 is zstd's default).
    pub compression_level: i32,
}

impl Default for LogStoreOptions {
    fn default() -> Self {
        Self { segment_size: 1024 * 1024, compression_level: 3 }
    }
}

/// Reads and writes build logs in a [`BlobStore`].
#[derive(Debug)]
pub struct LogStore<S> {
    store: Arc<S>,
    options: LogStoreOptions,
}

impl<S> Clone for LogStore<S> {
    fn clone(&self) -> Self {
        Self { store: Arc::clone(&self.store), options: self.options }
    }
}

impl<S: BlobStore> LogStore<S> {
    /// Creates a log store on top of `store`.
    pub fn new(store: S, mut options: LogStoreOptions) -> Self {
        options.segment_size = options.segment_size.max(1);
        Self { store: Arc::new(store), options }
    }

    /// Opens a writer for `build`.
    ///
    /// If the build already has an open (not closed) log, for example after a service restart,
    /// writing continues at its end. A closed log returns [`LogError::Closed`].
    pub async fn open_writer(&self, build: &BuildRef) -> Result<LogWriter<S>, LogError> {
        let prefix = build.prefix()?;
        let manifest = match read_manifest(&*self.store, &prefix).await? {
            Some(m) if m.closed => return Err(LogError::Closed),
            Some(m) => m,
            None => Manifest::default(),
        };
        Ok(LogWriter {
            store: Arc::clone(&self.store),
            prefix,
            manifest,
            buf: Vec::new(),
            options: self.options,
        })
    }

    /// The build's manifest, or `None` if it has no log.
    pub async fn manifest(&self, build: &BuildRef) -> Result<Option<Manifest>, LogError> {
        read_manifest(&*self.store, &build.prefix()?).await
    }

    /// Reads up to `limit` bytes starting at `offset`.
    ///
    /// Returns fewer bytes at the end of the log, and an empty buffer when `offset` is at or past
    /// the end. Only flushed data is visible to readers.
    pub async fn read(&self, build: &BuildRef, offset: u64, limit: usize) -> Result<Bytes, LogError> {
        let prefix = build.prefix()?;
        let manifest = read_manifest(&*self.store, &prefix).await?.ok_or(LogError::NotFound)?;
        if limit == 0 || offset >= manifest.total_len {
            return Ok(Bytes::new());
        }
        let end = offset.saturating_add(limit as u64).min(manifest.total_len);
        let mut out = Vec::with_capacity(to_usize(end - offset)?);

        for seg in manifest.overlapping(offset, end) {
            let raw = self.read_segment(&prefix, seg).await?;
            let from = to_usize(offset.saturating_sub(seg.start))?;
            let to = to_usize((end - seg.start).min(seg.raw_len))?;
            let part = raw.get(from..to).ok_or_else(|| {
                LogError::Corrupt(format!("segment {} shorter than manifest says", seg.index))
            })?;
            out.extend_from_slice(part);
        }
        Ok(Bytes::from(out))
    }

    /// Deletes the build's log: segments first, then the manifest.
    pub async fn delete(&self, build: &BuildRef) -> Result<(), LogError> {
        let prefix = build.prefix()?;
        let manifest_key = prefix.join(MANIFEST_NAME)?;
        for key in self.store.list(&prefix).await? {
            // Exact-prefix check: `logs/x/1` must not delete `logs/x/10`.
            let in_build = key.as_str().strip_prefix(prefix.as_str()).is_some_and(|r| r.starts_with('/'));
            if in_build && key != manifest_key {
                self.store.delete(&key).await?;
            }
        }
        self.store.delete(&manifest_key).await?;
        Ok(())
    }

    async fn read_segment(&self, prefix: &Key, seg: &SegmentInfo) -> Result<Vec<u8>, LogError> {
        let key = segment_key(prefix, seg.index)?;
        let data = self.store.get(&key).await?.ok_or(LogError::MissingSegment(seg.index))?;
        let raw = tokio::task::spawn_blocking(move || zstd::stream::decode_all(data.as_ref()))
            .await?
            .map_err(LogError::Compression)?;
        if raw.len() as u64 != seg.raw_len {
            return Err(LogError::Corrupt(format!(
                "segment {} has {} bytes, manifest says {}",
                seg.index,
                raw.len(),
                seg.raw_len
            )));
        }
        Ok(raw)
    }
}

/// Appends to one build's log. Create it with [`LogStore::open_writer`].
///
/// Bytes are buffered until a full segment is ready, or until [`flush`](Self::flush) or
/// [`close`](Self::close) is called. Only one writer per build may exist at a time; the Java
/// adapter guarantees this.
#[derive(Debug)]
pub struct LogWriter<S> {
    store: Arc<S>,
    prefix: Key,
    manifest: Manifest,
    buf: Vec<u8>,
    options: LogStoreOptions,
}

impl<S: BlobStore> LogWriter<S> {
    /// Appends bytes exactly as given. Full segments are written to storage immediately.
    pub async fn append(&mut self, data: &[u8]) -> Result<(), LogError> {
        self.buf.extend_from_slice(data);
        while self.buf.len() >= self.options.segment_size {
            let rest = self.buf.split_off(self.options.segment_size);
            let full = std::mem::replace(&mut self.buf, rest);
            self.write_segment(full).await?;
        }
        Ok(())
    }

    /// Writes any buffered bytes as a (possibly short) segment, making them visible to readers.
    pub async fn flush(&mut self) -> Result<(), LogError> {
        if self.buf.is_empty() {
            return Ok(());
        }
        let data = std::mem::take(&mut self.buf);
        self.write_segment(data).await
    }

    /// Flushes and marks the log closed. Returns the final manifest.
    pub async fn close(mut self) -> Result<Manifest, LogError> {
        self.flush().await?;
        self.manifest.closed = true;
        self.write_manifest().await?;
        Ok(self.manifest)
    }

    /// Total bytes appended so far, including bytes not yet flushed.
    pub fn len(&self) -> u64 {
        self.manifest.total_len + self.buf.len() as u64
    }

    /// Whether nothing has been appended.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    async fn write_segment(&mut self, raw: Vec<u8>) -> Result<(), LogError> {
        let index = u32::try_from(self.manifest.segments.len())
            .map_err(|_| LogError::Corrupt("too many segments".into()))?;
        let raw_len = raw.len() as u64;
        let level = self.options.compression_level;
        let compressed = tokio::task::spawn_blocking(move || zstd::stream::encode_all(raw.as_slice(), level))
            .await?
            .map_err(LogError::Compression)?;
        let compressed_len = compressed.len() as u64;

        // Segment first, manifest second: a crash in between leaves an unlisted segment, which
        // readers ignore and the next write of this index overwrites.
        self.store.put(&segment_key(&self.prefix, index)?, Bytes::from(compressed)).await?;
        self.manifest.segments.push(SegmentInfo {
            index,
            start: self.manifest.total_len,
            raw_len,
            compressed_len,
        });
        self.manifest.total_len += raw_len;
        self.write_manifest().await
    }

    async fn write_manifest(&self) -> Result<(), LogError> {
        let json = serde_json::to_vec(&self.manifest)?;
        self.store.put(&self.prefix.join(MANIFEST_NAME)?, Bytes::from(json)).await?;
        Ok(())
    }
}

fn segment_key(prefix: &Key, index: u32) -> Result<Key, LogError> {
    Ok(prefix.join(&format!("seg-{index:06}.zst"))?)
}

async fn read_manifest<S: BlobStore>(store: &S, prefix: &Key) -> Result<Option<Manifest>, LogError> {
    let Some(data) = store.get(&prefix.join(MANIFEST_NAME)?).await? else {
        return Ok(None);
    };
    let manifest: Manifest = serde_json::from_slice(&data)?;
    if manifest.format != MANIFEST_FORMAT {
        return Err(LogError::UnsupportedFormat(manifest.format));
    }
    manifest.validate().map_err(LogError::Corrupt)?;
    Ok(Some(manifest))
}

fn to_usize(n: u64) -> Result<usize, LogError> {
    usize::try_from(n).map_err(|_| LogError::TooLarge(n))
}
