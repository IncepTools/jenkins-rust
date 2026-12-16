use std::collections::BTreeMap;
use std::future::{Future, ready};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use bytes::Bytes;

use crate::{BlobStore, Key, StorageError};

/// In-memory [`BlobStore`] for tests. Cloning shares the same data.
#[derive(Debug, Clone, Default)]
pub struct MemoryStore {
    blobs: Arc<Mutex<BTreeMap<Key, Bytes>>>,
}

impl MemoryStore {
    /// Creates an empty store.
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> MutexGuard<'_, BTreeMap<Key, Bytes>> {
        // A poisoned lock only means another test thread panicked; the map is still usable.
        self.blobs.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl BlobStore for MemoryStore {
    // Nothing here awaits, so each method returns an already-completed future.
    fn put(&self, key: &Key, data: Bytes) -> impl Future<Output = Result<(), StorageError>> + Send {
        self.lock().insert(key.clone(), data);
        ready(Ok(()))
    }

    fn get(&self, key: &Key) -> impl Future<Output = Result<Option<Bytes>, StorageError>> + Send {
        ready(Ok(self.lock().get(key).cloned()))
    }

    fn delete(&self, key: &Key) -> impl Future<Output = Result<(), StorageError>> + Send {
        self.lock().remove(key);
        ready(Ok(()))
    }

    fn list(&self, prefix: &Key) -> impl Future<Output = Result<Vec<Key>, StorageError>> + Send {
        let keys = self
            .lock()
            .keys()
            .filter(|k| k.as_str().starts_with(prefix.as_str()))
            .cloned()
            .collect();
        ready(Ok(keys))
    }
}
