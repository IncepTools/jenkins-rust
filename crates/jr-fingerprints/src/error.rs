//! Errors of the fingerprint store.

use std::time::Duration;

use jr_storage::{KeyError, StorageError};

/// Why a fingerprint operation failed.
#[derive(Debug, thiserror::Error)]
pub enum FingerprintError {
    /// The id is not 32 lowercase hex characters.
    #[error("invalid fingerprint id {0}")]
    InvalidId(String),
    /// A request field is invalid (for example a missing record or a bad page token).
    #[error("invalid request: {0}")]
    Invalid(String),
    /// The encoded record is larger than the configured maximum.
    #[error("fingerprint record is {size} bytes; the maximum is {max}")]
    TooLarge {
        /// Encoded size of the record.
        size: usize,
        /// Configured maximum.
        max: usize,
    },
    /// A storage key could not be built. Ids are validated first, so this is a bug.
    #[error("storage key: {0}")]
    Key(#[from] KeyError),
    /// The storage backend failed.
    #[error("storage: {0}")]
    Storage(#[from] StorageError),
    /// A storage operation did not finish in time. It may or may not have taken effect;
    /// `Save` and `Delete` are safe to retry.
    #[error("storage {op} timed out after {after:?}")]
    Timeout {
        /// Operation that timed out.
        op: &'static str,
        /// The timeout that was exceeded.
        after: Duration,
    },
    /// A stored record could not be decoded, or does not match its key.
    #[error("corrupt fingerprint record {key}: {reason}")]
    Corrupt {
        /// Storage key of the record.
        key: String,
        /// What is wrong with it.
        reason: String,
    },
    /// A stored record has a format version this build does not know (written by a newer
    /// version of the service).
    #[error("fingerprint record {key} has unsupported format version {version}")]
    UnsupportedFormat {
        /// Storage key of the record.
        key: String,
        /// Its format version.
        version: u32,
    },
}
