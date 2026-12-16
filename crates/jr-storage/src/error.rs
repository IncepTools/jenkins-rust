use std::path::PathBuf;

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
}
