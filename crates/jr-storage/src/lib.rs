//! Storage abstraction for `jr-` services.
//!
//! Services store opaque blobs under validated [`Key`]s through the [`BlobStore`] trait.
//! Backends:
//!
//! - [`MemoryStore`]: in-memory, for tests.
//! - [`LocalFsStore`]: a directory on local disk, with atomic writes.
//! - `ObjectStoreBackend` (cargo feature `object-store`): any `object_store::ObjectStore`.
//!   Add the `aws`, `gcp` or `azure` feature for S3, Google Cloud Storage or Azure Blob Storage.

mod error;
mod key;
mod local;
mod memory;
#[cfg(feature = "object-store")]
mod objstore;

use std::future::Future;

use bytes::Bytes;

pub use error::StorageError;
pub use key::{Key, KeyError, MAX_KEY_LEN};
pub use local::LocalFsStore;
pub use memory::MemoryStore;
/// Re-export, so users build stores with the same `object_store` version this crate uses.
#[cfg(feature = "object-store")]
pub use object_store;
#[cfg(feature = "object-store")]
pub use objstore::{DEFAULT_OBJECT_STORE_TIMEOUT, ObjectStoreBackend};

/// A store of immutable-by-convention blobs addressed by [`Key`].
///
/// `put` replaces the whole blob atomically: readers see either the old or the new content,
/// never a mix.
pub trait BlobStore: Send + Sync + 'static {
    /// Writes `data` under `key`, replacing any existing blob.
    fn put(&self, key: &Key, data: Bytes) -> impl Future<Output = Result<(), StorageError>> + Send;

    /// Reads the blob, or `Ok(None)` if it does not exist.
    fn get(&self, key: &Key) -> impl Future<Output = Result<Option<Bytes>, StorageError>> + Send;

    /// Deletes the blob. Deleting a missing blob is not an error.
    fn delete(&self, key: &Key) -> impl Future<Output = Result<(), StorageError>> + Send;

    /// Lists keys that start with `prefix`, sorted.
    fn list(&self, prefix: &Key) -> impl Future<Output = Result<Vec<Key>, StorageError>> + Send;
}
