//! Storage abstraction for `jr-` services.
//!
//! Services store opaque blobs under validated [`Key`]s through the [`BlobStore`] trait.
//! Backends:
//!
//! - [`MemoryStore`]: in-memory, for tests.
//! - [`LocalFsStore`]: a directory on local disk, with atomic writes.
//!
//! Object-storage backends (S3, GCS, Azure) are added later behind the same trait.

mod error;
mod key;
mod local;
mod memory;

use std::future::Future;

use bytes::Bytes;

pub use error::StorageError;
pub use key::{Key, KeyError, MAX_KEY_LEN};
pub use local::LocalFsStore;
pub use memory::MemoryStore;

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
