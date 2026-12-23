//! `jr-fingerprints` service binary.
//!
//! Wiring only: configuration, structured logging, metrics, storage set-up, the gRPC API
//! (`jr.fingerprints.v1.FingerprintService`) on its own port, health and metrics endpoints
//! over HTTP, and graceful shutdown of both servers. All logic lives in the library
//! (see `docs/components/fingerprints.md`).

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::Context as _;
use clap::Parser;
use jr_common::{LogFormat, Readiness, TelemetryConfig};
use jr_fingerprints::{
    ClientAuth, FingerprintServiceConfig, FingerprintStore, FingerprintsService, ServeOptions,
    ServingState, StoreOptions, TlsConfig,
};
use jr_storage::LocalFsStore;
use serde::Deserialize;
use tokio::sync::watch;

/// Fingerprint storage service for Jenkins.
#[derive(Debug, Parser)]
#[command(version, about)]
struct Cli {
    /// Path to a TOML config file. Without it, built-in defaults are used.
    #[arg(long, env = "JR_FINGERPRINTS_CONFIG")]
    config: Option<PathBuf>,
}

/// Service configuration. See `config/jr-fingerprints.example.toml`.
#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Config {
    /// Address for the HTTP health and metrics endpoints.
    listen: SocketAddr,
    /// Address for the gRPC API.
    grpc_listen: SocketAddr,
    /// Directory for fingerprint records when using the local filesystem backend.
    data_dir: PathBuf,
    /// `text` or `json`.
    log_format: LogFormat,
    /// Largest encoded fingerprint record accepted by `Save`.
    max_record_bytes: usize,
    /// Ids per `List` page when the request asks for 0.
    default_page_size: u32,
    /// Server cap on the `List` page size.
    max_page_size: u32,
    /// Most first-level shards (of 256) one `List` call reads.
    max_shards_per_list: usize,
    /// Most ids one `LoadBatch` request may name.
    max_batch_ids: u32,
    /// Bytes of records one `LoadBatch` response aims to stay under.
    max_batch_bytes: usize,
    /// Storage reads one `LoadBatch` call runs at the same time.
    batch_read_concurrency: u32,
    /// Timeout for each storage operation.
    storage_timeout_secs: u64,
    /// Maximum concurrent HTTP/2 streams per gRPC connection.
    grpc_max_concurrent_streams: u32,
    /// After a shutdown signal, how long running calls may take before the process exits.
    shutdown_grace_secs: u64,
    /// How often storage is checked for `/readyz` and gRPC health.
    health_check_interval_secs: u64,
    /// `[tls]`: TLS and mutual TLS on the gRPC port (off by default).
    tls: TlsConfig,
    /// `[telemetry]`: OpenTelemetry trace export (off by default).
    telemetry: TelemetryConfig,
}

impl Default for Config {
    fn default() -> Self {
        let store = StoreOptions::default();
        let api = FingerprintServiceConfig::default();
        Self {
            listen: SocketAddr::from(([127, 0, 0, 1], 7430)),
            grpc_listen: SocketAddr::from(([127, 0, 0, 1], 7431)),
            data_dir: PathBuf::from("data/jr-fingerprints"),
            log_format: LogFormat::Text,
            max_record_bytes: store.max_record_bytes,
            default_page_size: api.default_page_size,
            max_page_size: api.max_page_size,
            max_shards_per_list: store.max_shards_per_list,
            max_batch_ids: api.max_batch_ids,
            max_batch_bytes: api.max_batch_bytes,
            batch_read_concurrency: api.batch_read_concurrency,
            storage_timeout_secs: store.storage_timeout.as_secs(),
            grpc_max_concurrent_streams: api.max_concurrent_streams,
            shutdown_grace_secs: 30,
            health_check_interval_secs: 5,
            tls: TlsConfig::default(),
            telemetry: TelemetryConfig::default(),
        }
    }
}

impl Config {
    fn store(&self) -> StoreOptions {
        StoreOptions {
            max_record_bytes: self.max_record_bytes,
            storage_timeout: Duration::from_secs(self.storage_timeout_secs),
            max_shards_per_list: self.max_shards_per_list,
        }
    }

    fn api(&self) -> FingerprintServiceConfig {
        FingerprintServiceConfig {
            default_page_size: self.default_page_size,
            max_page_size: self.max_page_size,
            max_concurrent_streams: self.grpc_max_concurrent_streams,
            max_batch_ids: self.max_batch_ids,
            max_batch_bytes: self.max_batch_bytes,
            batch_read_concurrency: self.batch_read_concurrency,
        }
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let cfg: Config = jr_common::load_config(cli.config.as_deref())?;
    let telemetry =
        jr_common::init_telemetry_with(cfg.log_format, &cfg.telemetry, "jr-fingerprints")?;
    let metrics = jr_common::init_metrics()?;
    jr_fingerprints::describe_metrics();
    metrics.spawn_upkeep(Duration::from_secs(5));

    let tls = cfg.tls.load(cfg.grpc_listen)?;
    match &tls {
        None if !cfg.grpc_listen.ip().is_loopback() => tracing::warn!(
            grpc_listen = %cfg.grpc_listen,
            "INSECURE: gRPC is plaintext on a non-loopback address (allow_plaintext = true). \
             Anyone who can reach this port can read, change and delete fingerprints. \
             Configure [tls] with client_ca_file."
        ),
        None => tracing::info!("gRPC is plaintext on a loopback address"),
        Some(t) if t.client_auth() == ClientAuth::None => tracing::warn!(
            "gRPC uses TLS without client certificates: any client that reaches this port can \
             read, change and delete fingerprints. Set [tls] client_ca_file for mutual TLS."
        ),
        Some(_) => tracing::info!("gRPC uses mutual TLS"),
    }
    let backend = LocalFsStore::open(&cfg.data_dir)
        .await
        .with_context(|| format!("opening data directory {}", cfg.data_dir.display()))?;
    let store = FingerprintStore::new(backend, cfg.store());
    let service = FingerprintsService::new(store.clone(), cfg.api());

    let readiness = Readiness::new();
    let state = ServingState::new(readiness.clone()).await;
    let app = jr_common::health_router(readiness.clone()).merge(metrics.router());
    let http_listener = tokio::net::TcpListener::bind(cfg.listen)
        .await
        .with_context(|| format!("binding {}", cfg.listen))?;
    let grpc_listener = tokio::net::TcpListener::bind(cfg.grpc_listen)
        .await
        .with_context(|| format!("binding {}", cfg.grpc_listen))?;

    // One signal stops both servers.
    let (stop_tx, stop_rx) = watch::channel(false);
    tokio::spawn({
        let service = service.clone();
        let state = state.clone();
        async move {
            jr_common::shutdown::signal().await;
            state.begin_shutdown().await;
            service.begin_shutdown();
            stop_tx.send_replace(true);
        }
    });

    // Ready (HTTP /readyz and gRPC health) only while storage answers.
    tokio::spawn(jr_fingerprints::run_storage_probe(
        store,
        state.clone(),
        Duration::from_secs(cfg.health_check_interval_secs),
        stop_rx.clone(),
    ));
    let info = jr_fingerprints::info();
    tracing::info!(
        listen = %cfg.listen,
        grpc_listen = %cfg.grpc_listen,
        data_dir = %cfg.data_dir.display(),
        version = %info.version,
        git_commit = %info.git_commit,
        "jr-fingerprints started"
    );
    let http = async {
        axum::serve(http_listener, app)
            .with_graceful_shutdown(stopped(stop_rx.clone()))
            .await
            .context("HTTP server")
    };
    let grpc = async {
        let options = ServeOptions {
            tls,
            health: Some(state),
        };
        jr_fingerprints::serve(grpc_listener, service, options, stopped(stop_rx.clone()))
            .await
            .context("gRPC server")
    };
    let grace = Duration::from_secs(cfg.shutdown_grace_secs);
    let deadline = async {
        stopped(stop_rx.clone()).await;
        tokio::time::sleep(grace).await;
    };
    tokio::select! {
        result = async { tokio::try_join!(http, grpc) } => { result?; }
        () = deadline => {
            tracing::warn!(?grace, "calls still running after the shutdown grace period; exiting");
        }
    }
    tracing::info!("jr-fingerprints stopped");
    // Send the last spans; bounded so a dead collector can't block exit.
    telemetry.shutdown(Duration::from_secs(5)).await;
    Ok(())
}

/// Completes once the stop flag is set (or its sender is gone).
async fn stopped(mut rx: watch::Receiver<bool>) {
    let _ = rx.wait_for(|stop| *stop).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn example_config_lists_the_defaults() {
        let example: Config =
            toml::from_str(include_str!("../../../config/jr-fingerprints.example.toml")).unwrap();
        let defaults = Config::default();
        assert_eq!(format!("{example:?}"), format!("{defaults:?}"));
        assert_eq!(example.listen.port(), 7430);
        assert_eq!(example.grpc_listen.port(), 7431);
        assert_eq!(example.store(), StoreOptions::default());
        assert_eq!(example.api(), FingerprintServiceConfig::default());
    }
}
