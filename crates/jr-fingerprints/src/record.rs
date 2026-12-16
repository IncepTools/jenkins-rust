//! The stored form of one fingerprint: a versioned protobuf record.
//!
//! ```text
//! StoredRecord {
//!   format_version: uint32 = 1   // RECORD_FORMAT
//!   fingerprint:    jr.fingerprints.v1.Fingerprint
//! }
//! ```
//!
//! The payload reuses the v1 wire message, which only ever gains fields, so a newer service
//! reads older records. A record with a newer `format_version` is refused rather than guessed
//! at (rule R9). The encoded bytes are pinned by a snapshot test.

use bytes::Bytes;
use jr_proto::fingerprints::v1 as pb;
use prost::Message as _;

use crate::FingerprintError;

/// Format version written by this build.
pub const RECORD_FORMAT: u32 = 1;

/// The record as stored. Field numbers are part of the on-disk format: never renumber them.
#[derive(Clone, PartialEq, prost::Message)]
struct StoredRecord {
    /// [`RECORD_FORMAT`] at the time of writing.
    #[prost(uint32, tag = "1")]
    format_version: u32,
    /// The fingerprint exactly as the adapter sent it.
    #[prost(message, optional, tag = "2")]
    fingerprint: Option<pb::Fingerprint>,
}

/// Encodes `fp` as a current-format record.
pub fn encode_record(fp: &pb::Fingerprint) -> Bytes {
    StoredRecord {
        format_version: RECORD_FORMAT,
        fingerprint: Some(fp.clone()),
    }
    .encode_to_vec()
    .into()
}

/// Decodes a record read from `key`.
///
/// # Errors
///
/// [`FingerprintError::Corrupt`] if the bytes do not decode or the fingerprint is missing;
/// [`FingerprintError::UnsupportedFormat`] for a format version other than [`RECORD_FORMAT`].
pub fn decode_record(key: &str, data: &[u8]) -> Result<pb::Fingerprint, FingerprintError> {
    let corrupt = |reason: String| FingerprintError::Corrupt {
        key: key.to_owned(),
        reason,
    };
    let record = StoredRecord::decode(data).map_err(|e| corrupt(e.to_string()))?;
    match record.format_version {
        RECORD_FORMAT => {}
        0 => return Err(corrupt("format version is missing".into())),
        version => {
            return Err(FingerprintError::UnsupportedFormat {
                key: key.to_owned(),
                version,
            });
        }
    }
    record
        .fingerprint
        .ok_or_else(|| corrupt("record has no fingerprint".into()))
}
