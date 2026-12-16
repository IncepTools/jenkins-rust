//! `jr-logd` service binary.
//!
//! Current scope: configuration, structured logging, storage set-up, health endpoints and
//! graceful shutdown. The gRPC API for the Java adapter is the next milestone
//! (see `docs/components/logd.md`).

use std::net::SocketAddr;
use std::path::PathBuf;

use anyhow::Context as _;
use clap::Parser;
use jr_common::{LogFormat, Readiness};
use jr_logd::{LogStore, LogStoreOptions};
use jr_storage::LocalFsStore;
use serde::Deserialize;

/// Console log storage service for Jenkins builds.
#[derive(Debug, Parser)]
#[command(version, about)]
struct Cli {
    /// Path to a TOML config file. Without it, built-in defaults are used.
    #[arg(long, env = "JR_LOGD_CONFIG")]
    config: Option<PathBuf>,
}

/// Service configuration. See `config/jr-logd.example.toml`.
#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Config {
    /// Address for health (and later gRPC) endpoints.
    listen: SocketAddr,
    /// Directory for log data when using the local filesystem backend.
    data_dir: PathBuf,
    /// `text` or `json`.
    log_format: LogFormat,
    /// Uncompressed bytes per segment.
    segment_size: usize,
    /// zstd level.
    compression_level: i32,
}

impl Default for Config {
    fn default() -> Self {
        let opts = LogStoreOptions::default();
        Self {
            listen: SocketAddr::from(([127, 0, 0, 1], 7410)),
            data_dir: PathBuf::from("data/jr-logd"),
            log_format: LogFormat::Text,
            segment_size: opts.segment_size,
            compression_level: opts.compression_level,
        }
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let cfg: Config = jr_common::load_config(cli.config.as_deref())?;
    jr_common::init_telemetry(cfg.log_format);

    let store = LocalFsStore::open(&cfg.data_dir)
        .await
        .with_context(|| format!("opening data directory {}", cfg.data_dir.display()))?;
    let _logs = LogStore::new(
        store,
        LogStoreOptions { segment_size: cfg.segment_size, compression_level: cfg.compression_level },
    );

    let readiness = Readiness::new();
    readiness.set(true);
    let app = jr_common::health_router(readiness);

    let listener = tokio::net::TcpListener::bind(cfg.listen)
        .await
        .with_context(|| format!("binding {}", cfg.listen))?;
    tracing::info!(listen = %cfg.listen, data_dir = %cfg.data_dir.display(), "jr-logd started");
    axum::serve(listener, app).with_graceful_shutdown(jr_common::shutdown::signal()).await?;
    tracing::info!("jr-logd stopped");
    Ok(())
}
