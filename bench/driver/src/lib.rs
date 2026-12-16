//! `jr-bench-driver`: fixed-rate load for benchmarks (docs/06 §6.4): build triggers and page
//! reads against Jenkins, and signed GitHub-style webhooks. Results are latency percentiles
//! and error counts as JSON.
//!
//! Credentials come only from environment variables ([`secret`]) and are never logged or
//! written to a report.

#![forbid(unsafe_code)]

pub mod jenkins;
pub mod pace;
pub mod secret;
pub mod stats;
pub mod webhook;

pub use pace::{Pace, PaceError, run};
pub use stats::{Latency, Outcome, Report};
