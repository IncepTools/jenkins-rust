//! Core of `jr-artifacts`: artifact storage for Jenkins builds (JEP-202 external artifact
//! storage).
//!
//! Each file is uploaded once, in fixed-size **chunks**, to a [`jr_storage::BlobStore`],
//! with a SHA-256 per chunk and for the whole file. An **upload record** lists the chunk hashes.
//! A per-build JSON [`Manifest`] maps relative paths to uploads; [`ArtifactStore::commit`]
//! writes it in one atomic `put`, which is what makes files visible. Every read checks each
//! chunk against its recorded SHA-256 (see `docs/components/artifacts.md`).
//!
//! The gRPC API (`jr.artifacts.v1.ArtifactService`, see
//! `proto/jr/artifacts/v1/artifacts.proto`) is [`ArtifactsService`]. `Upload` needs a write
//! token from `BeginArchive`, signed by [`TokenSigner`].
//!
//! Layout in the store:
//!
//! ```text
//! artifacts/<hex(job full name)>/<build number>/manifest.json
//! artifacts/<hex(job full name)>/<build number>/uploads/<upload id>/meta.json
//! artifacts/<hex(job full name)>/<build number>/uploads/<upload id>/c-000000
//! ```
//!
//! Uploads that are never committed are deleted by [`UploadGc`] after a TTL.

mod build_ref;
mod digest;
mod error;
mod gc;
mod grpc;
mod health;
mod manifest;
mod path;
mod store;
mod tls;
mod token;

pub use build_ref::BuildRef;
pub use error::ArtifactError;
pub use gc::{
    DEFAULT_UPLOAD_GC_INTERVAL, DEFAULT_UPLOAD_GC_TTL, GcReport, METRIC_GC_BYTES_RECLAIMED,
    METRIC_GC_ERRORS, METRIC_GC_UPLOADS_RECLAIMED, UploadGc, run_upload_gc,
};
pub use grpc::{
    ArtifactServiceConfig, ArtifactsService, METRIC_ACTIVE_READS, METRIC_ACTIVE_UPLOADS,
    METRIC_HASH_MISMATCHES, METRIC_READ_BYTES, METRIC_RPC_ERRORS, METRIC_RPC_REQUESTS,
    METRIC_UPLOAD_BYTES, ServeOptions, describe_metrics, serve, status_from,
};
pub use health::{
    API_PACKAGES, ARTIFACT_SERVICE_NAME, InfoServiceImpl, ServingState, info, run_storage_probe,
};
pub use manifest::{
    EntryKind, FileEntry, ListEntry, ListPage, MANIFEST_FORMAT, Manifest, StatInfo, UPLOAD_FORMAT,
    UploadRecord,
};
pub use path::{ArtifactPath, MAX_PATH_BYTES, MAX_SEGMENT_BYTES, parse_dir};
pub use store::{ArtifactStore, ArtifactStoreOptions, CommitSummary, FileReader, UploadWriter};
pub use tls::{ClientAuth, TlsConfig, TlsError, TlsSettings, install_crypto_provider};
pub use token::{TokenError, TokenKey, TokenKeyError, TokenSigner};
