//! Helpers shared by the integration tests.

#![allow(dead_code, unreachable_pub, clippy::unwrap_used)]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};

use bytes::Bytes;
use jr_history::{BuildFilter, HistoryStore, StoreOptions};
use jr_proto::history::v1 as pb;
use jr_storage::{BlobStore, Key, MemoryStore, StorageError};

/// A summary as the adapter would send it for a finished build.
pub fn build(job: &str, number: i32, timestamp_millis: i64) -> pb::BuildSummary {
    pb::BuildSummary {
        job: job.into(),
        number,
        queue_id: i64::from(number) + 1000,
        display_name: format!("#{number}"),
        result: "SUCCESS".into(),
        timestamp_millis,
        start_time_millis: timestamp_millis + 1,
        duration_millis: 42,
        ..pb::BuildSummary::default()
    }
}

pub fn filter_all() -> BuildFilter {
    BuildFilter::parse(None).unwrap()
}

pub fn numbers(builds: &[pb::BuildSummary]) -> Vec<i32> {
    builds.iter().map(|b| b.number).collect()
}

pub fn open<S: BlobStore>(backend: S) -> HistoryStore<S> {
    HistoryStore::new(backend, StoreOptions::default())
}

pub fn open_with<S: BlobStore>(backend: S, opts: StoreOptions) -> HistoryStore<S> {
    HistoryStore::new(backend, opts)
}

/// A [`MemoryStore`] that simulates a crash: after a set number of successful writes, every
/// write fails until [`FailingStore::heal`]. It can also hang every call (for timeouts).
#[derive(Debug, Clone)]
pub struct FailingStore {
    inner: MemoryStore,
    /// Writes left before failing; negative means never fail.
    left: Arc<AtomicI64>,
    hang: Arc<AtomicBool>,
}

impl FailingStore {
    pub fn new() -> Self {
        Self {
            inner: MemoryStore::new(),
            left: Arc::new(AtomicI64::new(-1)),
            hang: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn fail_write_after(&self, writes: u32) {
        self.left.store(i64::from(writes), Ordering::SeqCst);
    }

    pub fn heal(&self) {
        self.left.store(-1, Ordering::SeqCst);
        self.hang.store(false, Ordering::SeqCst);
    }

    pub fn hang(&self) {
        self.hang.store(true, Ordering::SeqCst);
    }

    async fn gate(&self, write: bool, key: &Key) -> Result<(), StorageError> {
        if self.hang.load(Ordering::SeqCst) {
            std::future::pending::<()>().await;
        }
        if !write {
            return Ok(());
        }
        let left = self.left.load(Ordering::SeqCst);
        if left < 0 {
            return Ok(());
        }
        if left == 0 {
            return Err(StorageError::Io {
                path: key.as_str().into(),
                source: std::io::Error::other("simulated crash"),
            });
        }
        self.left.store(left - 1, Ordering::SeqCst);
        Ok(())
    }
}

impl BlobStore for FailingStore {
    async fn put(&self, key: &Key, data: Bytes) -> Result<(), StorageError> {
        self.gate(true, key).await?;
        self.inner.put(key, data).await
    }

    async fn get(&self, key: &Key) -> Result<Option<Bytes>, StorageError> {
        self.gate(false, key).await?;
        self.inner.get(key).await
    }

    async fn delete(&self, key: &Key) -> Result<(), StorageError> {
        self.gate(true, key).await?;
        self.inner.delete(key).await
    }

    async fn list(&self, prefix: &Key) -> Result<Vec<Key>, StorageError> {
        self.gate(false, prefix).await?;
        self.inner.list(prefix).await
    }
}
