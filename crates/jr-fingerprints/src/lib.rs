//! Core of `jr-fingerprints`: fingerprint storage for Jenkins.
//!
//! A fingerprint (`hudson.model.Fingerprint`) records which builds produced and used a file,
//! keyed by the file's MD5. The controller's Java adapter implements Jenkins' pluggable
//! `jenkins.fingerprints.FingerprintStorage` (JEP-226) and calls this service over gRPC
//! (`jr.fingerprints.v1.FingerprintService`, see `proto/jr/fingerprints/v1/fingerprints.proto`),
//! which is [`FingerprintsService`].
//!
//! Each fingerprint is one versioned protobuf record (see [`RECORD_FORMAT`]) in a
//! [`jr_storage::BlobStore`], sharded like Jenkins' own files:
//!
//! ```text
//! fp/<xx>/<yy>/<id>      id = 32 lowercase hex characters, xx = id[0..2], yy = id[2..4]
//! ```
//!
//! Records are stored and returned exactly as sent, facets included (opaque bytes). The
//! [`RangeSet`] port is for code that must change usage ranges the way Jenkins does.
//! Design: `docs/components/fingerprints.md`.

mod error;
mod grpc;
mod health;
mod id;
mod ranges;
mod record;
mod store;
mod tls;

pub use error::FingerprintError;
pub use grpc::{
    FingerprintServiceConfig, FingerprintsService, METRIC_RPC_ERRORS, METRIC_RPC_REQUESTS,
    METRIC_RPC_SECONDS, ServeOptions, describe_metrics, serve, status_from,
};
pub use health::{
    API_PACKAGES, FINGERPRINT_SERVICE_NAME, InfoServiceImpl, ServingState, info, run_storage_probe,
};
pub use id::{FingerprintId, ID_LEN};
pub use ranges::{Range, RangeError, RangeSet};
pub use record::{RECORD_FORMAT, decode_record, encode_record};
pub use store::{FingerprintStore, ListPage, StoreOptions};
pub use tls::{ClientAuth, TlsConfig, TlsError, TlsSettings, install_crypto_provider};
