use jr_storage::{KeyError, StorageError};

/// Errors from artifact storage.
#[derive(Debug, thiserror::Error)]
pub enum ArtifactError {
    /// The storage backend failed.
    #[error(transparent)]
    Storage(#[from] StorageError),
    /// A storage key could not be built.
    #[error(transparent)]
    Key(#[from] KeyError),
    /// The build reference is invalid.
    #[error("invalid build reference: {0}")]
    InvalidBuild(String),
    /// An artifact path is invalid (traversal, absolute, too long, forbidden character).
    #[error("invalid artifact path: {0}")]
    InvalidPath(String),
    /// An upload id is not in the server's format.
    #[error("invalid upload id")]
    InvalidUploadId,
    /// No such file, or the build has no committed archive.
    #[error("not found: {0}")]
    NotFound(String),
    /// A named upload does not exist (never finished, or deleted).
    #[error("upload {0} does not exist")]
    UnknownUpload(String),
    /// The bytes received do not match the SHA-256 the sender declared.
    #[error("uploaded bytes do not match the declared SHA-256")]
    UploadHashMismatch,
    /// A stored chunk does not match the SHA-256 recorded when it was written.
    #[error("stored data of {path:?} (chunk {chunk}) does not match its SHA-256")]
    HashMismatch {
        /// Artifact path.
        path: String,
        /// Chunk index.
        chunk: u32,
    },
    /// Stored data or metadata is inconsistent.
    #[error("artifact data is corrupt: {0}")]
    Corrupt(String),
    /// A stored manifest or upload record has a format this version does not understand.
    #[error("unsupported format {0}")]
    UnsupportedFormat(u32),
    /// A JSON record could not be encoded or decoded.
    #[error("metadata error: {0}")]
    Json(#[from] serde_json::Error),
    /// A configured limit was exceeded (file size, files per build, uploads per commit).
    #[error("limit exceeded: {0}")]
    Limit(String),
    /// A storage call did not finish within the configured timeout.
    #[error("storage operation timed out after {0:?}")]
    Timeout(std::time::Duration),
    /// A blocking background task failed.
    #[error("background task failed: {0}")]
    Task(#[from] tokio::task::JoinError),
}
