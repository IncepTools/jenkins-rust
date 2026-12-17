//! Errors of the event queue.

use std::time::Duration;

use jr_storage::{KeyError, StorageError};

/// Why a queue operation failed.
#[derive(Debug, thiserror::Error)]
pub enum EventsError {
    /// The queue holds its maximum number of events or bytes. Nothing was stored; the sender
    /// should retry later.
    #[error("event queue is full ({events} events, {bytes} bytes)")]
    QueueFull {
        /// Events currently queued.
        events: usize,
        /// Payload bytes currently queued.
        bytes: u64,
    },
    /// A storage key could not be built. Sequences are numbers, so this is a bug.
    #[error("storage key: {0}")]
    Key(#[from] KeyError),
    /// The storage backend failed.
    #[error("storage: {0}")]
    Storage(#[from] StorageError),
    /// A storage operation did not finish in time. It may or may not have taken effect.
    #[error("storage {op} timed out after {after:?}")]
    Timeout {
        /// Operation that timed out.
        op: &'static str,
        /// The timeout that was exceeded.
        after: Duration,
    },
    /// A stored event could not be decoded, or does not match its key.
    #[error("corrupt event record {key}: {reason}")]
    Corrupt {
        /// Storage key of the record.
        key: String,
        /// What is wrong with it.
        reason: String,
    },
    /// A stored event has a format version this build does not know (written by a newer
    /// version of the service).
    #[error("event record {key} has unsupported format version {version}")]
    UnsupportedFormat {
        /// Storage key of the record.
        key: String,
        /// Its format version.
        version: u32,
    },
}
