use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use bytes::Bytes;

use crate::key::RESERVED_SUFFIX as TMP_SUFFIX;
use crate::{BlobStore, Key, StorageError};

/// [`BlobStore`] backed by a directory on local disk.
///
/// Writes go to a temporary file in the same directory and are then renamed into place, so a
/// crash never leaves a half-written blob under a real key.
///
/// Keys are case-sensitive, so the directory must be on a case-sensitive filesystem (the
/// Linux default). On a case-insensitive one, such as the macOS default, keys that differ
/// only by case land on the same file.
#[derive(Debug)]
pub struct LocalFsStore {
    root: PathBuf,
    tmp_counter: AtomicU64,
}

impl LocalFsStore {
    /// Uses `root` as the store directory, creating it if needed.
    pub async fn open(root: impl Into<PathBuf>) -> Result<Self, StorageError> {
        let root = root.into();
        tokio::fs::create_dir_all(&root)
            .await
            .map_err(|source| io(&root, source))?;
        Ok(Self {
            root,
            tmp_counter: AtomicU64::new(0),
        })
    }

    fn path_of(&self, key: &Key) -> PathBuf {
        // Safe: `Key` guarantees no absolute paths, `.` or `..` segments.
        self.root.join(key.as_str())
    }
}

fn io(path: &Path, source: std::io::Error) -> StorageError {
    StorageError::Io {
        path: path.to_path_buf(),
        source,
    }
}

impl BlobStore for LocalFsStore {
    async fn put(&self, key: &Key, data: Bytes) -> Result<(), StorageError> {
        let path = self.path_of(key);
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| io(parent, e))?;
        }
        let n = self.tmp_counter.fetch_add(1, Ordering::Relaxed);
        let tmp = path.with_extension(format!("{}.{n}{TMP_SUFFIX}", std::process::id()));
        tokio::fs::write(&tmp, &data)
            .await
            .map_err(|e| io(&tmp, e))?;
        if let Err(e) = tokio::fs::rename(&tmp, &path).await {
            let _ = tokio::fs::remove_file(&tmp).await;
            return Err(io(&path, e));
        }
        Ok(())
    }

    async fn get(&self, key: &Key) -> Result<Option<Bytes>, StorageError> {
        let path = self.path_of(key);
        match tokio::fs::read(&path).await {
            Ok(data) => Ok(Some(Bytes::from(data))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(io(&path, e)),
        }
    }

    async fn delete(&self, key: &Key) -> Result<(), StorageError> {
        let path = self.path_of(key);
        match tokio::fs::remove_file(&path).await {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(io(&path, e)),
        }
    }

    async fn list(&self, prefix: &Key) -> Result<Vec<Key>, StorageError> {
        // A key starts with `prefix` only if it lives in the directory named by the prefix's
        // complete segments, under an entry whose name starts with the last (possibly partial)
        // segment. So read that one directory, keep the entries whose names match, and walk
        // only the matching subdirectories. Everything below a matching directory matches.
        let (dir, stem) = match prefix.as_str().rsplit_once('/') {
            Some((dir, stem)) => (self.root.join(dir), stem),
            None => (self.root.clone(), prefix.as_str()),
        };
        let mut out = Vec::new();
        // (directory, whether its entries still need the `stem` filter). Iterative, because
        // async code cannot recurse without boxing.
        let mut stack = vec![(dir, true)];
        while let Some((dir, filter)) = stack.pop() {
            let mut entries = match tokio::fs::read_dir(&dir).await {
                Ok(e) => e,
                // The prefix names a directory that does not exist, or a path through a regular
                // file: no key can start with it.
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                    ) =>
                {
                    continue;
                }
                Err(e) => return Err(io(&dir, e)),
            };
            while let Some(entry) = entries.next_entry().await.map_err(|e| io(&dir, e))? {
                if filter && !entry.file_name().to_string_lossy().starts_with(stem) {
                    continue;
                }
                let path = entry.path();
                let kind = entry.file_type().await.map_err(|e| io(&path, e))?;
                if kind.is_dir() {
                    stack.push((path, false));
                    continue;
                }
                let Ok(rel) = path.strip_prefix(&self.root) else {
                    continue;
                };
                let rel = rel
                    .to_string_lossy()
                    .replace(std::path::MAIN_SEPARATOR, "/");
                if rel.ends_with(TMP_SUFFIX) {
                    continue;
                }
                // Always true by construction; kept as a cheap guard on the invariant.
                if rel.starts_with(prefix.as_str()) {
                    out.push(Key::new(rel.clone()).map_err(|_| StorageError::CorruptKey(rel))?);
                }
            }
        }
        out.sort();
        Ok(out)
    }
}
