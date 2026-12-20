//! `jr-diff`: the equivalence checker of the migration plan
//! ([§10.5](https://github.com/IncepTools/jenkins-rust/blob/main/docs/10-migration-plan.md#105-equivalence-verification)).
//!
//! A [`Scenario`] lists steps: HTTP requests (`GET` reads, `POST` triggers, `GET` polls that
//! wait for a JSON field) and Jenkins CLI commands. [`run_scenario`] runs each one against two
//! controllers, "left" (stock) and "right" (component enabled), started from the same
//! `JENKINS_HOME` snapshot, and compares what comes back:
//!
//! - the HTTP status code or CLI exit code, always;
//! - the response headers the step names;
//! - the body or CLI standard output, as raw bytes ([`compare_byte_streams`]), as a SHA-256
//!   hash, as JSON compared by structure ([`diff_json`]), or as text; and CLI standard error.
//!
//! Volatile values are hidden only by the scenario's reviewed [`Normalise`] list: JSON
//! pointers for `json` bodies, regular expressions for `text` bodies, CLI standard error and
//! header values. Every entry carries a reason.
//!
//! The comparison logic is pure and tested without a network. Credentials are never logged
//! or put in a report.

mod bytes_diff;
mod corpus;
mod json_diff;
mod report;
mod runner;
mod scenario;
mod text_norm;

pub use bytes_diff::{ByteStreams, BytesOutcome, FirstDifference, Need, WINDOW, compare_chunks};
pub use corpus::{Corpus, CorpusCase, CorpusError};
pub use json_diff::{
    JsonDifference, JsonDifferenceKind, MAX_REPORTED, NORMALISED, PointerPattern, diff_json,
    normalise,
};
pub use report::{BodyOutcome, HeaderDifference, Report, StepReport};
pub use runner::{
    CliLauncher, Credentials, RunError, RunOptions, Secret, Target, URL_PLACEHOLDER,
    compare_byte_streams, install_crypto_provider, run_scenario,
};
pub use scenario::{
    BodyMode, FORMAT_VERSION, MAX_CLI_ARGS, MAX_FILE_BYTES, MAX_HEADERS, MAX_NORMALISE,
    MAX_PATH_BYTES, MAX_STEPS, MAX_UNTIL_SECS, MIN_INTERVAL_MS, Method, Normalise, Scenario,
    ScenarioError, Step, Until,
};
pub use text_norm::{MAX_PATTERN_BYTES, TextRule, normalise_text};
