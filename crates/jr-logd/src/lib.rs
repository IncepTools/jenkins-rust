//! Core of `jr-logd`: console log storage for Jenkins builds.
//!
//! Logs are appended through a [`LogWriter`], cut into fixed-size **segments**, compressed with
//! zstd and written to a [`jr_storage::BlobStore`]. A JSON [`Manifest`] per build records the
//! segments and total length. [`LogStore::read`] returns **exactly** the bytes that were
//! written for any offset and length. That guarantee is what keeps the Jenkins console
//! unchanged (see `docs/components/logd.md`).
//!
//! The gRPC API (`jr.logd.v1.LogService`, see `proto/jr/logd/v1/logd.proto`) is
//! [`LogdService`]. `Append` needs a write token from `Open`, signed by [`TokenSigner`].
//!
//! Layout in the store:
//!
//! ```text
//! logs/<hex(job full name)>/<build number>/manifest.json
//! logs/<hex(job full name)>/<build number>/seg-000000.zst
//! ```

mod build_ref;
mod error;
mod grpc;
mod health;
mod manifest;
mod store;
mod tls;
mod token;

pub use build_ref::BuildRef;
pub use error::LogError;
pub use grpc::{
    LogServiceConfig, LogdService, METRIC_ACTIVE_TAILS, METRIC_ACTIVE_WRITERS, METRIC_APPEND_BYTES,
    METRIC_READ_SECONDS, METRIC_RPC_ERRORS, METRIC_RPC_REQUESTS, ServeOptions, describe_metrics,
    serve, status_from,
};
pub use health::{
    API_PACKAGES, InfoServiceImpl, LOG_SERVICE_NAME, ServingState, info, run_storage_probe,
};
pub use manifest::{MANIFEST_FORMAT, Manifest, SegmentInfo};
pub use store::{LogStore, LogStoreOptions, LogWriter};
pub use tls::{ClientAuth, TlsConfig, TlsError, TlsSettings, install_crypto_provider};
pub use token::{TokenError, TokenKey, TokenKeyError, TokenSigner};
