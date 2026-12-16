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
        Self {
            segment_size: 1024 * 1024,
            compression_level: 3,
        }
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
        Self {
            store: Arc::clone(&self.store),
            options: self.options,
        }
    }
}

impl<S: BlobStore> LogStore<S> {
    /// Creates a log store on top of `store`.
    pub fn new(store: S, mut options: LogStoreOptions) -> Self {
        options.segment_size = options.segment_size.max(1);
        Self {
            store: Arc::new(store),
            options,
        }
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
            tail: Vec::new(),
            buf: Vec::new(),
            options: self.options,
        })
    }

    /// Checks that the storage backend answers, with one `get` of a key that never exists.
    /// Used by the readiness probe.
    pub async fn check(&self) -> Result<(), LogError> {
        let key = Key::new("logs/health-probe")?;
        self.store.get(&key).await?;
        Ok(())
    }

    /// The build's manifest, or `None` if it has no log.
    pub async fn manifest(&self, build: &BuildRef) -> Result<Option<Manifest>, LogError> {
        read_manifest(&*self.store, &build.prefix()?).await
    }

    /// Reads up to `limit` bytes starting at `offset`.
    ///
    /// Returns fewer bytes at the end of the log, and an empty buffer when `offset` is at or past
    /// the end. Only flushed data is visible to readers.
    pub async fn read(
        &self,
        build: &BuildRef,
        offset: u64,
        limit: usize,
    ) -> Result<Bytes, LogError> {
        let prefix = build.prefix()?;
        let manifest = read_manifest(&*self.store, &prefix)
            .await?
            .ok_or(LogError::NotFound)?;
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
            let in_build = key
                .as_str()
                .strip_prefix(prefix.as_str())
                .is_some_and(|r| r.starts_with('/'));
            if in_build && key != manifest_key {
                self.store.delete(&key).await?;
            }
        }
        self.store.delete(&manifest_key).await?;
        Ok(())
    }

    async fn read_segment(&self, prefix: &Key, seg: &SegmentInfo) -> Result<Vec<u8>, LogError> {
        let key = segment_key(prefix, seg.index)?;
        let data = self
            .store
            .get(&key)
            .await?
            .ok_or(LogError::MissingSegment(seg.index))?;
        let raw = tokio::task::spawn_blocking(move || zstd::stream::decode_all(data.as_ref()))
            .await?
            .map_err(LogError::Compression)?;
        // A segment may be *longer* than the manifest says: the writer extends the last,
        // partial segment in place (segment first, manifest second), so a reader with the old
        // manifest, or a crash between the two writes, sees extra bytes after the listed ones.
        // Segments only ever grow at the end, so the first `raw_len` bytes are always the ones
        // the manifest describes. A shorter segment is corruption.
        let mut raw = raw;
        if (raw.len() as u64) < seg.raw_len {
            return Err(LogError::Corrupt(format!(
                "segment {} has {} bytes, manifest says {}",
                seg.index,
                raw.len(),
                seg.raw_len
            )));
        }
        raw.truncate(to_usize(seg.raw_len)?);
        Ok(raw)
    }
}

/// Appends to one build's log. Create it with [`LogStore::open_writer`].
///
/// Bytes are buffered until a full segment is ready, or until [`flush`](Self::flush) or
/// [`close`](Self::close) is called. Only one writer per build may exist at a time; the Java
/// adapter guarantees this.
///
/// **Small flushes are cheap.** A flush that leaves the last segment shorter than
/// `segment_size` keeps its bytes in memory. The next flush rewrites that same segment, longer,
/// instead of adding a new short one, so frequent flushes don't multiply segments or grow the
/// manifest. Memory per writer stays below two segments plus one appended chunk.
///
/// **After any error, drop the writer** and open a new one with [`LogStore::open_writer`]: it
/// continues from the last durable state. The gRPC service does this automatically.
#[derive(Debug)]
pub struct LogWriter<S> {
    store: Arc<S>,
    prefix: Key,
    manifest: Manifest,
    /// Raw bytes of the manifest's last segment, when it is partial and this writer wrote it.
    /// Empty otherwise (for example right after a resume).
    tail: Vec<u8>,
    /// Bytes appended but not yet in storage.
    buf: Vec<u8>,
    options: LogStoreOptions,
}

impl<S: BlobStore> LogWriter<S> {
    /// Appends bytes exactly as given. Full segments are written to storage immediately, with
    /// one manifest write for the whole call.
    pub async fn append(&mut self, data: &[u8]) -> Result<(), LogError> {
        self.buf.extend_from_slice(data);
        if self.tail.len().saturating_add(self.buf.len()) >= self.options.segment_size {
            self.write_out(false).await?;
        }
        Ok(())
    }

    /// Makes every buffered byte durable and visible to readers.
    ///
    /// If the last segment is partial and was written by this writer, it is rewritten with the
    /// new bytes added, instead of starting a new short segment.
    pub async fn flush(&mut self) -> Result<(), LogError> {
        if self.buf.is_empty() {
            return Ok(());
        }
        self.write_out(true).await
    }

    /// Bytes appended but not yet durable.
    pub fn buffered_len(&self) -> usize {
        self.buf.len()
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

    /// Bytes that are durably stored and visible to readers (excludes the unflushed buffer).
    pub fn flushed_len(&self) -> u64 {
        self.manifest.total_len
    }

    /// Cuts `tail + buf` into segments and writes them, then the manifest once.
    ///
    /// With `all`, a final partial segment is written too (and kept as the new `tail`);
    /// without it, the remainder stays in `buf`. If `tail` is not empty, the first segment
    /// written replaces the manifest's last (partial) segment under the same index.
    async fn write_out(&mut self, all: bool) -> Result<(), LogError> {
        let seg_size = self.options.segment_size;
        let replace_last = !self.tail.is_empty();
        let mut data = std::mem::take(&mut self.tail);
        data.extend_from_slice(&self.buf);
        self.buf.clear();

        let full = data.len() / seg_size;
        let cut = full.saturating_mul(seg_size);
        let (pieces_end, rest) = if all {
            (data.len(), Vec::new())
        } else {
            (cut, data.get(cut..).unwrap_or_default().to_vec())
        };
        data.truncate(pieces_end);
        if data.is_empty() {
            self.buf = rest;
            return Ok(());
        }

        // Compress every piece in one blocking task (R6).
        let level = self.options.compression_level;
        let (data, compressed) = tokio::task::spawn_blocking(move || {
            let out: Result<Vec<Vec<u8>>, std::io::Error> = data
                .chunks(seg_size)
                .map(|c| zstd::stream::encode_all(c, level))
                .collect();
            (data, out)
        })
        .await?;
        let compressed = compressed.map_err(LogError::Compression)?;

        let mut manifest = self.manifest.clone();
        if replace_last {
            let last = manifest
                .segments
                .pop()
                .ok_or_else(|| LogError::Corrupt("partial tail without a segment".into()))?;
            manifest.total_len = last.start;
        }
        // Segments first, manifest second: a crash in between leaves unlisted segments (ignored
        // by readers, overwritten by the next write of that index) or a listed segment that
        // grew at the end (readers use only its first `raw_len` bytes).
        for (piece, packed) in data.chunks(seg_size).zip(compressed) {
            let index = u32::try_from(manifest.segments.len())
                .map_err(|_| LogError::Corrupt("too many segments".into()))?;
            let raw_len = piece.len() as u64;
            let compressed_len = packed.len() as u64;
            self.store
                .put(&segment_key(&self.prefix, index)?, Bytes::from(packed))
                .await?;
            manifest.segments.push(SegmentInfo {
                index,
                start: manifest.total_len,
                raw_len,
                compressed_len,
            });
            manifest.total_len += raw_len;
        }
        let last_len = data.len() % seg_size;
        let tail = if last_len == 0 {
            Vec::new()
        } else {
            data.get(data.len() - last_len..)
                .unwrap_or_default()
                .to_vec()
        };
        self.manifest = manifest;
        self.write_manifest().await?;
        self.tail = tail;
        self.buf = rest;
        Ok(())
    }

    /// Writes the current manifest. Used by the gRPC `Open` call so that a new, still empty
    /// log exists in storage.
    pub(crate) async fn write_manifest(&self) -> Result<(), LogError> {
        let json = serde_json::to_vec(&self.manifest)?;
        self.store
            .put(&self.prefix.join(MANIFEST_NAME)?, Bytes::from(json))
            .await?;
        Ok(())
    }
}

fn segment_key(prefix: &Key, index: u32) -> Result<Key, LogError> {
    Ok(prefix.join(&format!("seg-{index:06}.zst"))?)
}

async fn read_manifest<S: BlobStore>(
    store: &S,
    prefix: &Key,
) -> Result<Option<Manifest>, LogError> {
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
