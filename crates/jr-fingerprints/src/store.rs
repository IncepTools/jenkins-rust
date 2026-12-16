//! [`FingerprintStore`]: fingerprint records on a [`BlobStore`], one blob per fingerprint.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use jr_proto::fingerprints::v1 as pb;
use jr_storage::{BlobStore, Key, StorageError};

use crate::id::ROOT;
use crate::record::{decode_record, encode_record};
use crate::{FingerprintError, FingerprintId};

/// Limits and timeouts of a [`FingerprintStore`]. Zero values are raised to the minimum.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreOptions {
    /// Largest encoded record accepted by [`FingerprintStore::save`].
    pub max_record_bytes: usize,
    /// Timeout for each storage operation.
    pub storage_timeout: Duration,
    /// Most first-level shards (`fp/<xx>`, 256 in all) one [`FingerprintStore::list`] call reads.
    /// Bounds the storage work of one page when the store is sparse.
    pub max_shards_per_list: usize,
}

impl Default for StoreOptions {
    fn default() -> Self {
        Self {
            max_record_bytes: 4 * 1024 * 1024,
            storage_timeout: Duration::from_secs(30),
            max_shards_per_list: 32,
        }
    }
}

impl StoreOptions {
    fn normalised(mut self) -> Self {
        self.max_record_bytes = self.max_record_bytes.max(1);
        self.storage_timeout = self.storage_timeout.max(Duration::from_millis(1));
        self.max_shards_per_list = self.max_shards_per_list.clamp(1, SHARDS);
        self
    }
}

/// Number of first-level shards (`00` to `ff`).
const SHARDS: usize = 256;

/// One page of [`FingerprintStore::list`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListPage {
    /// Ids in ascending order.
    pub ids: Vec<FingerprintId>,
    /// Pass this as `after` to get the next page; `None` when the iteration is complete.
    pub next: Option<FingerprintId>,
}

/// Fingerprint records in a [`BlobStore`], under `fp/<xx>/<yy>/<id>` (see
/// [`FingerprintId::key`]). Cheap to clone; clones share the store.
pub struct FingerprintStore<S> {
    store: Arc<S>,
    opts: StoreOptions,
}

impl<S> Clone for FingerprintStore<S> {
    fn clone(&self) -> Self {
        Self {
            store: Arc::clone(&self.store),
            opts: self.opts.clone(),
        }
    }
}

impl<S> std::fmt::Debug for FingerprintStore<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FingerprintStore")
            .field("opts", &self.opts)
            .finish_non_exhaustive()
    }
}

impl<S: BlobStore> FingerprintStore<S> {
    /// Wraps `store`.
    pub fn new(store: S, opts: StoreOptions) -> Self {
        Self {
            store: Arc::new(store),
            opts: opts.normalised(),
        }
    }

    /// The effective (normalised) options.
    pub fn options(&self) -> &StoreOptions {
        &self.opts
    }

    /// Stores `fp`, replacing any record with the same id. The record is stored as given.
    ///
    /// # Errors
    ///
    /// [`FingerprintError::InvalidId`] for a bad id, [`FingerprintError::TooLarge`] above
    /// `max_record_bytes`, storage errors and timeouts.
    pub async fn save(&self, fp: &pb::Fingerprint) -> Result<(), FingerprintError> {
        let id = FingerprintId::parse(&fp.id)?;
        let data = encode_record(fp);
        if data.len() > self.opts.max_record_bytes {
            return Err(FingerprintError::TooLarge {
                size: data.len(),
                max: self.opts.max_record_bytes,
            });
        }
        let key = id.key()?;
        self.timed("put", self.store.put(&key, data)).await
    }

    /// The record with this id, or `None`.
    ///
    /// # Errors
    ///
    /// Storage errors and timeouts; [`FingerprintError::Corrupt`] if the stored record does
    /// not decode or belongs to another id; [`FingerprintError::UnsupportedFormat`].
    pub async fn load(
        &self,
        id: &FingerprintId,
    ) -> Result<Option<pb::Fingerprint>, FingerprintError> {
        let key = id.key()?;
        let Some(data) = self.timed("get", self.store.get(&key)).await? else {
            return Ok(None);
        };
        let fp = decode_record(key.as_str(), &data)?;
        if fp.id != id.as_str() {
            return Err(FingerprintError::Corrupt {
                key: key.to_string(),
                reason: "record holds a different id".into(),
            });
        }
        Ok(Some(fp))
    }

    /// Deletes the record. Deleting a missing record is not an error.
    ///
    /// # Errors
    ///
    /// Storage errors and timeouts.
    pub async fn delete(&self, id: &FingerprintId) -> Result<(), FingerprintError> {
        let key = id.key()?;
        self.timed("delete", self.store.delete(&key)).await
    }

    /// Checks that storage answers, with one cheap read.
    ///
    /// # Errors
    ///
    /// Storage errors and timeouts.
    pub async fn check(&self) -> Result<(), FingerprintError> {
        let key = Key::new(format!("{ROOT}-health-probe"))?;
        self.timed("get", self.store.get(&key)).await.map(drop)
    }

    /// Up to `limit` ids greater than `after` (all ids when `after` is `None`), in ascending
    /// order.
    ///
    /// Reads one first-level shard (`fp/<xx>`) at a time and at most `max_shards_per_list`
    /// shards per call, so a page may be short, even empty, while `next` is still set. Because
    /// the position is an id, not an offset, records saved or deleted between calls never make
    /// the iteration skip or repeat another id.
    ///
    /// # Errors
    ///
    /// Storage errors and timeouts. Keys under `fp/` that are not fingerprint records are
    /// skipped with a warning.
    pub async fn list(
        &self,
        after: Option<&FingerprintId>,
        limit: usize,
    ) -> Result<ListPage, FingerprintError> {
        let limit = limit.max(1);
        let mut shard = match after {
            None => 0,
            // `after` is the largest id of its shard: that shard is done.
            Some(a) if *a == FingerprintId::last_in_shard(a.shard_index()) => {
                usize::from(a.shard_index()) + 1
            }
            Some(a) => usize::from(a.shard_index()),
        };
        let mut ids = Vec::new();
        let mut read = 0;
        while shard < SHARDS && read < self.opts.max_shards_per_list {
            let prefix = Key::new(format!("{ROOT}/{shard:02x}"))?;
            let keys = self.timed("list", self.store.list(&prefix)).await?;
            read += 1;
            let mut found: Vec<FingerprintId> = keys
                .iter()
                .filter_map(|k| {
                    let id = FingerprintId::from_key(k);
                    if id.is_none() {
                        tracing::warn!(key = %k, "skipping a key that is not a fingerprint record");
                    }
                    id
                })
                .filter(|id| after.is_none_or(|a| id > a))
                .collect();
            // Backends return keys sorted, and key order is id order; sort anyway (cheap).
            found.sort_unstable();
            for id in found {
                ids.push(id);
                if ids.len() == limit {
                    let next = ids.last().cloned();
                    return Ok(ListPage { ids, next });
                }
            }
            shard += 1;
        }
        // Every id up to the end of the last shard read has been returned. (At least one shard
        // was read whenever `shard < SHARDS` here: `max_shards_per_list` is at least 1.)
        let next = (shard < SHARDS).then(|| {
            let done = u8::try_from(shard.saturating_sub(1)).unwrap_or(u8::MAX);
            FingerprintId::last_in_shard(done)
        });
        Ok(ListPage { ids, next })
    }

    async fn timed<T>(
        &self,
        op: &'static str,
        fut: impl Future<Output = Result<T, StorageError>>,
    ) -> Result<T, FingerprintError> {
        let after = self.opts.storage_timeout;
        if let Ok(result) = tokio::time::timeout(after, fut).await {
            result.map_err(FingerprintError::from)
        } else {
            tracing::warn!(op, ?after, "storage operation timed out");
            Err(FingerprintError::Timeout { op, after })
        }
    }
}
