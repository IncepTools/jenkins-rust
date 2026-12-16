use std::collections::BTreeMap;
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
    async fn put(&self, key: &Key, data: Bytes) -> Result<(), StorageError> {
        self.lock().insert(key.clone(), data);
        Ok(())
    }

    async fn get(&self, key: &Key) -> Result<Option<Bytes>, StorageError> {
        Ok(self.lock().get(key).cloned())
    }

    async fn delete(&self, key: &Key) -> Result<(), StorageError> {
        self.lock().remove(key);
        Ok(())
    }

    async fn list(&self, prefix: &Key) -> Result<Vec<Key>, StorageError> {
        Ok(self
            .lock()
            .keys()
            .filter(|k| k.as_str().starts_with(prefix.as_str()))
            .cloned()
            .collect())
    }
}
