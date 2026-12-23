//! Core of `jr-history`: the build history index.
//!
//! The index is a **derived, read-side copy** of build summaries. Jenkins keeps every build in
//! `jobs/<job>/builds/<n>/build.xml`, and those files stay the record of truth: the index can be
//! dropped and rebuilt from them at any time. The Java adapter feeds it from public listener
//! events (`RunListener`, `SaveableListener`, `ItemListener`) and a backfill, and reads it to
//! serve its own history pages over `jr.history.v1.HistoryService`
//! (`proto/jr/history/v1/history.proto`), which is [`HistoryApi`].
//!
//! Storage is a [`jr_storage::BlobStore`]: per job a head and chunks of 128 builds, as
//! versioned protobuf records (see [`RECORD_FORMAT`]). Reads skip chunks by the number and time
//! bounds kept in the head; every call does bounded work.
//!
//! The service never decides who may see a build: a read names the jobs it may return, and the
//! adapter names only jobs the user can read (AGENTS.md rule 3).
//! Design: `docs/components/history.md`.

mod error;
mod grpc;
mod health;
mod model;
mod record;
mod store;
mod tls;

pub use error::HistoryError;
pub use grpc::{
    HistoryApi, HistoryServiceConfig, METRIC_RPC_ERRORS, METRIC_RPC_REQUESTS, METRIC_RPC_SECONDS,
    METRIC_TOO_BROAD, ServeOptions, describe_metrics, serve, status_from,
};
pub use health::{
    API_PACKAGES, HISTORY_SERVICE_NAME, InfoServiceImpl, ServingState, info, run_storage_probe,
};
pub use model::{
    BuildFilter, JobName, MAX_JOB_NAME_BYTES, MAX_SEARCH_VALUES, RESULTS, STATUS_BUILDING,
    SearchKey, check_summary,
};
pub use record::{CHUNK_BUILDS, RECORD_FORMAT, chunk_index};
pub use store::{HistoryStore, JobState, ListPage, SearchPage, StoreOptions};
pub use tls::{ClientAuth, TlsConfig, TlsError, TlsSettings, install_crypto_provider};
