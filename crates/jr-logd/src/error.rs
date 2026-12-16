use jr_storage::{KeyError, StorageError};

/// Errors from log storage.
#[derive(Debug, thiserror::Error)]
pub enum LogError {
    /// The storage backend failed.
    #[error(transparent)]
    Storage(#[from] StorageError),
    /// A storage key could not be built.
    #[error(transparent)]
    Key(#[from] KeyError),
    /// The build reference is invalid.
    #[error("invalid build reference: {0}")]
    InvalidBuild(String),
    /// No log exists for this build.
    #[error("no log exists for this build")]
    NotFound,
    /// The log was closed; no more writes are accepted.
    #[error("log is closed")]
    Closed,
    /// The manifest lists a segment that is not in storage.
    #[error("segment {0} is missing from storage")]
    MissingSegment(u32),
    /// Stored data does not match the manifest.
    #[error("log data is corrupt: {0}")]
    Corrupt(String),
    /// The manifest has a format this version does not understand.
    #[error("unsupported manifest format {0}")]
    UnsupportedFormat(u32),
    /// Compressing or decompressing a segment failed.
    #[error("compression error: {0}")]
    Compression(#[source] std::io::Error),
    /// The manifest could not be encoded or decoded.
    #[error("manifest error: {0}")]
    Manifest(#[from] serde_json::Error),
    /// A blocking background task failed.
    #[error("background task failed: {0}")]
    Task(#[from] tokio::task::JoinError),
    /// A size does not fit in memory on this platform.
    #[error("size {0} does not fit in memory")]
    TooLarge(u64),
}
