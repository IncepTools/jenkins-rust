//! `jr-bench-gen`: writes a synthetic `JENKINS_HOME` for benchmarks (docs/06 §6.2).
//!
//! The output is deterministic: the same [`Spec`] and seed give byte-identical files. Formats
//! follow what stock Jenkins and its plugins write; `bench/README.md` lists where each was
//! checked.

#![forbid(unsafe_code)]

pub mod formats;
pub mod generate;
pub mod logs;
pub mod rng;
pub mod size;
pub mod spec;
pub mod xml;

pub use generate::{EPOCH_MS, GenError, Summary, generate};
pub use size::{SizeEstimate, estimate};
pub use spec::{LogShape, Preset, Spec, SpecError};
