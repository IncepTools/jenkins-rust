//! Core of `jr-logd`: console log storage for Jenkins builds.
//!
//! Logs are appended through a [`LogWriter`], cut into fixed-size **segments**, compressed with
//! zstd and written to a [`jr_storage::BlobStore`]. A JSON [`Manifest`] per build records the
//! segments and total length. [`LogStore::read`] returns **exactly** the bytes that were
//! written for any offset and length. That guarantee is what keeps the Jenkins console
//! unchanged (see `docs/components/logd.md`).
//!
//! Layout in the store:
//!
//! ```text
//! logs/<hex(job full name)>/<build number>/manifest.json
//! logs/<hex(job full name)>/<build number>/seg-000000.zst
//! ```

mod build_ref;
mod error;
mod manifest;
mod store;

pub use build_ref::BuildRef;
pub use error::LogError;
pub use manifest::{MANIFEST_FORMAT, Manifest, SegmentInfo};
pub use store::{LogStore, LogStoreOptions, LogWriter};
