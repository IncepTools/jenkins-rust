//! The stored form of one queued webhook: a versioned protobuf record.
//!
//! ```text
//! StoredEvent {
//!   format_version: uint32 = 1   // RECORD_FORMAT
//!   event:          jr.events.v1.Event
//! }
//! ```
//!
//! The payload reuses the v1 wire message, which only ever gains fields, so a newer service
//! reads older records. A record with a newer `format_version` is refused rather than guessed
//! at (rule R9). The encoded bytes are pinned by a snapshot test.

use bytes::Bytes;
use jr_proto::events::v1 as pb;
use prost::Message as _;

use crate::EventsError;

/// Format version written by this build.
pub const RECORD_FORMAT: u32 = 1;

/// The record as stored. Field numbers are part of the on-disk format: never renumber them.
#[derive(Clone, PartialEq, prost::Message)]
struct StoredEvent {
    /// [`RECORD_FORMAT`] at the time of writing.
    #[prost(uint32, tag = "1")]
    format_version: u32,
    /// The event as accepted.
    #[prost(message, optional, tag = "2")]
    event: Option<pb::Event>,
}

/// Encodes `event` as a current-format record.
pub fn encode_record(event: &pb::Event) -> Bytes {
    StoredEvent {
        format_version: RECORD_FORMAT,
        event: Some(event.clone()),
    }
    .encode_to_vec()
    .into()
}

/// Decodes a record read from `key`.
///
/// # Errors
///
/// [`EventsError::Corrupt`] if the bytes do not decode or the event is missing;
/// [`EventsError::UnsupportedFormat`] for a format version other than [`RECORD_FORMAT`].
pub fn decode_record(key: &str, data: &[u8]) -> Result<pb::Event, EventsError> {
    let corrupt = |reason: String| EventsError::Corrupt {
        key: key.to_owned(),
        reason,
    };
    let record = StoredEvent::decode(data).map_err(|e| corrupt(e.to_string()))?;
    match record.format_version {
        RECORD_FORMAT => {}
        0 => return Err(corrupt("format version is missing".into())),
        version => {
            return Err(EventsError::UnsupportedFormat {
                key: key.to_owned(),
                version,
            });
        }
    }
    record
        .event
        .ok_or_else(|| corrupt("record has no event".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> pb::Event {
        pb::Event {
            sequence: 7,
            provider: pb::Provider::Github.into(),
            event_type: "push".into(),
            delivery_id: "d1".into(),
            repository: "o/r".into(),
            git_ref: "refs/heads/main".into(),
            head: "ab".into(),
            received_unix_millis: 1,
            headers: vec![pb::Header {
                name: "X-GitHub-Event".into(),
                value: "push".into(),
            }],
            payload: b"{}".to_vec(),
            coalesced: 0,
            observe_only: true,
            delivery_attempt: 0,
            ref_change: pb::RefChange::Unspecified.into(),
            repository_urls: Vec::new(),
        }
    }

    #[test]
    fn roundtrip() {
        let ev = sample();
        assert_eq!(decode_record("k", &encode_record(&ev)).unwrap(), ev);
    }

    /// Format pin (R9): change only together with a `RECORD_FORMAT` bump.
    #[test]
    fn encoding_is_pinned() {
        let bytes = encode_record(&sample());
        let hex: String = bytes.iter().fold(String::new(), |mut s, b| {
            let _ = std::fmt::Write::write_fmt(&mut s, format_args!("{b:02x}"));
            s
        });
        assert_eq!(
            hex,
            "08011248080710011a0470757368220264312a036f2f72320f726566732f68656164732f6d61696e3a\
             02616240014a160a0e582d4769744875622d4576656e7412047075736852027b7d6001"
        );
    }

    /// Records written before `ref_change` and `repository_urls` existed are the pinned bytes
    /// above, and still decode, with the new fields empty. Records with the new fields keep
    /// format 1: protobuf readers skip fields they do not know, so an older jr-events still
    /// reads them after a rollback.
    #[test]
    fn native_fields_keep_format_1() {
        let mut ev = sample();
        ev.ref_change = pb::RefChange::Created.into();
        ev.repository_urls = vec!["https://scm.example.invalid/o/r".into()];
        let bytes = encode_record(&ev);
        assert_eq!(decode_record("k", &bytes).unwrap(), ev);
        let stored = StoredEvent::decode(bytes.as_ref()).unwrap();
        assert_eq!(stored.format_version, RECORD_FORMAT);
        assert_eq!(RECORD_FORMAT, 1);
        // The legacy record remains decodable. The outer length prefix changes when the
        // appended fields are present, so compare decoded records rather than byte offsets.
        let old = encode_record(&sample());
        let legacy = StoredEvent::decode(old.as_ref()).unwrap();
        assert_eq!(legacy.format_version, RECORD_FORMAT);
        assert_eq!(legacy.event.unwrap().payload, sample().payload);
    }

    #[test]
    fn bad_records_rejected() {
        assert!(matches!(
            decode_record("k", b"\xff\xff"),
            Err(EventsError::Corrupt { .. })
        ));
        let no_version = StoredEvent {
            format_version: 0,
            event: Some(sample()),
        }
        .encode_to_vec();
        assert!(matches!(
            decode_record("k", &no_version),
            Err(EventsError::Corrupt { .. })
        ));
        let newer = StoredEvent {
            format_version: 2,
            event: Some(sample()),
        }
        .encode_to_vec();
        assert!(matches!(
            decode_record("k", &newer),
            Err(EventsError::UnsupportedFormat { version: 2, .. })
        ));
        let empty = StoredEvent {
            format_version: 1,
            event: None,
        }
        .encode_to_vec();
        assert!(matches!(
            decode_record("k", &empty),
            Err(EventsError::Corrupt { .. })
        ));
    }
}
