//! Errors of the history index.

use std::time::Duration;

use jr_storage::{KeyError, StorageError};

/// Why a history operation failed.
#[derive(Debug, thiserror::Error)]
pub enum HistoryError {
    /// A request field is invalid (bad job name, build number, result, status or filter).
    #[error("invalid request: {0}")]
    Invalid(String),
    /// An encoded build summary is larger than the configured maximum.
    #[error("build summary is {size} bytes; the maximum is {max}")]
    TooLarge {
        /// Encoded size of the summary.
        size: usize,
        /// Configured maximum.
        max: usize,
    },
    /// The operation conflicts with what the index holds (a rename onto a job that has builds).
    #[error("conflict: {0}")]
    Conflict(String),
    /// A storage key could not be built. Names are hashed first, so this is a bug.
    #[error("storage key: {0}")]
    Key(#[from] KeyError),
    /// The storage backend failed.
    #[error("storage: {0}")]
    Storage(#[from] StorageError),
    /// A storage operation did not finish in time. It may or may not have taken effect; every
    /// write is safe to retry.
    #[error("storage {op} timed out after {after:?}")]
    Timeout {
        /// Operation that timed out.
        op: &'static str,
        /// The timeout that was exceeded.
        after: Duration,
    },
    /// A stored record could not be decoded, or does not belong to its key.
    #[error("corrupt history record {key}: {reason}")]
    Corrupt {
        /// Storage key of the record.
        key: String,
        /// What is wrong with it.
        reason: String,
    },
    /// A stored record has a format version this build does not know (written by a newer
    /// version of the service).
    #[error("history record {key} has unsupported format version {version}")]
    UnsupportedFormat {
        /// Storage key of the record.
        key: String,
        /// Its format version.
        version: u32,
    },
    /// A background task (decoding a large record) failed to run.
    #[error("internal: {0}")]
    Internal(String),
}
