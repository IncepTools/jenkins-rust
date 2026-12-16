//! Structured logging setup shared by all services.

use serde::Deserialize;
use tracing_subscriber::EnvFilter;

/// Log output format.
#[derive(Debug, Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum LogFormat {
    /// Human-readable text, for local development.
    #[default]
    Text,
    /// One JSON object per line, for production log pipelines.
    Json,
}

/// Initialises the global `tracing` subscriber.
///
/// The level comes from the `RUST_LOG` environment variable (for example
/// `RUST_LOG=jr_logd=debug`), defaulting to `info`. Calling it twice is harmless: the second
/// call is ignored.
pub fn init_telemetry(format: LogFormat) {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let builder = tracing_subscriber::fmt().with_env_filter(filter).with_target(true);
    // `try_init` fails only if a subscriber is already set (e.g. in tests): ignore that.
    let _ = match format {
        LogFormat::Text => builder.try_init(),
        LogFormat::Json => builder.json().try_init(),
    };
}
