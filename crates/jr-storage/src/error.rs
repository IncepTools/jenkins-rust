use std::path::PathBuf;
use std::time::Duration;

/// Errors from a [`crate::BlobStore`].
#[derive(Debug, thiserror::Error)]
pub enum StorageError {
    /// An I/O operation on the local filesystem failed.
    #[error("I/O error on {path}: {source}")]
    Io {
        /// Path involved.
        path: PathBuf,
        /// Underlying error.
        #[source]
        source: std::io::Error,
    },
    /// A stored file name could not be turned back into a valid key.
    #[error("invalid key found in store: {0}")]
    CorruptKey(String),
    /// An object-store call failed (network, permissions, service error).
    ///
    /// Only returned by the object-store backend. "Not found" is never an error: `get` returns
    /// `Ok(None)` and `delete` succeeds.
    #[error("object store {op} failed for key {key:?}: {source}")]
    Backend {
        /// Operation that failed: `put`, `get`, `delete` or `list`.
        op: &'static str,
        /// Key (or list prefix) involved.
        key: String,
        /// Underlying error from the object-store client.
        #[source]
        source: Box<dyn std::error::Error + Send + Sync + 'static>,
    },
    /// A storage call did not finish within its timeout. The operation may or may not have
    /// taken effect; `put` and `delete` are safe to retry.
    #[error("object store {op} for key {key:?} timed out after {after:?}")]
    Timeout {
        /// Operation that timed out.
        op: &'static str,
        /// Key (or list prefix) involved.
        key: String,
        /// The timeout that was exceeded.
        after: Duration,
    },
}
