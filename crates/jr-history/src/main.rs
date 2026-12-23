//! `jr-history` service binary.
//!
//! Wiring only: configuration, structured logging, metrics, storage set-up, the gRPC API
//! (`jr.history.v1.HistoryService`) on its own port, health and metrics endpoints over HTTP,
//! and graceful shutdown of both servers. All logic lives in the library
//! (see `docs/components/history.md`).

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::Context as _;
use clap::Parser;
use jr_common::{LogFormat, Readiness, TelemetryConfig};
use jr_history::{
    ClientAuth, HistoryApi, HistoryServiceConfig, HistoryStore, ServeOptions, ServingState,
    StoreOptions, TlsConfig,
};
use jr_storage::LocalFsStore;
use serde::Deserialize;
use tokio::sync::watch;

/// Build history index service for Jenkins.
#[derive(Debug, Parser)]
#[command(version, about)]
struct Cli {
    /// Path to a TOML config file. Without it, built-in defaults are used.
    #[arg(long, env = "JR_HISTORY_CONFIG")]
    config: Option<PathBuf>,
}

/// Service configuration. See `config/jr-history.example.toml`.
#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Config {
    /// Address for the HTTP health and metrics endpoints.
    listen: SocketAddr,
    /// Address for the gRPC API.
    grpc_listen: SocketAddr,
    /// Directory for the index when using the local filesystem backend.
    data_dir: PathBuf,
    /// `text` or `json`.
    log_format: LogFormat,
    /// Largest encoded build summary accepted by `PutBuild`.
    max_summary_bytes: usize,
    /// Bytes of decoded records kept in memory.
    cache_bytes: usize,
    /// Builds per page when the request asks for 0.
    default_page_size: u32,
    /// Server cap on a request's `limit`.
    max_page_size: u32,
    /// Most builds one `ListBuilds` or `SearchBuilds` call looks at.
    max_scan_builds: u32,
    /// Most jobs one `SearchBuilds` call may name.
    max_search_jobs: u32,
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
        let api = HistoryServiceConfig::default();
        Self {
            listen: SocketAddr::from(([127, 0, 0, 1], 7450)),
            grpc_listen: SocketAddr::from(([127, 0, 0, 1], 7451)),
            data_dir: PathBuf::from("data/jr-history"),
            log_format: LogFormat::Text,
            max_summary_bytes: store.max_summary_bytes,
            cache_bytes: store.cache_bytes,
            default_page_size: api.default_page_size,
            max_page_size: api.max_page_size,
            max_scan_builds: api.max_scan_builds,
            max_search_jobs: api.max_search_jobs,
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
            max_summary_bytes: self.max_summary_bytes,
            storage_timeout: Duration::from_secs(self.storage_timeout_secs),
            cache_bytes: self.cache_bytes,
        }
    }

    fn api(&self) -> HistoryServiceConfig {
        HistoryServiceConfig {
            default_page_size: self.default_page_size,
            max_page_size: self.max_page_size,
            max_scan_builds: self.max_scan_builds,
            max_search_jobs: self.max_search_jobs,
            max_concurrent_streams: self.grpc_max_concurrent_streams,
        }
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let cfg: Config = jr_common::load_config(cli.config.as_deref())?;
    let telemetry = jr_common::init_telemetry_with(cfg.log_format, &cfg.telemetry, "jr-history")?;
    let metrics = jr_common::init_metrics()?;
    jr_history::describe_metrics();
    metrics.spawn_upkeep(Duration::from_secs(5));

    let tls = cfg.tls.load(cfg.grpc_listen)?;
    match &tls {
        None if !cfg.grpc_listen.ip().is_loopback() => tracing::warn!(
            grpc_listen = %cfg.grpc_listen,
            "INSECURE: gRPC is plaintext on a non-loopback address (allow_plaintext = true). \
             Anyone who can reach this port can read and change the build history index. \
             Configure [tls] with client_ca_file."
        ),
        None => tracing::info!("gRPC is plaintext on a loopback address"),
        Some(t) if t.client_auth() == ClientAuth::None => tracing::warn!(
            "gRPC uses TLS without client certificates: any client that reaches this port can \
             read and change the build history index. Set [tls] client_ca_file for mutual TLS."
        ),
        Some(_) => tracing::info!("gRPC uses mutual TLS"),
    }
    let backend = LocalFsStore::open(&cfg.data_dir)
        .await
        .with_context(|| format!("opening data directory {}", cfg.data_dir.display()))?;
    let store = HistoryStore::new(backend, cfg.store());
    let service = HistoryApi::new(store.clone(), cfg.api());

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
    tokio::spawn(jr_history::run_storage_probe(
        store,
        state.clone(),
        Duration::from_secs(cfg.health_check_interval_secs),
        stop_rx.clone(),
    ));
    let info = jr_history::info();
    tracing::info!(
        listen = %cfg.listen,
        grpc_listen = %cfg.grpc_listen,
        data_dir = %cfg.data_dir.display(),
        version = %info.version,
        git_commit = %info.git_commit,
        "jr-history started"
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
        jr_history::serve(grpc_listener, service, options, stopped(stop_rx.clone()))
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
    tracing::info!("jr-history stopped");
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
            toml::from_str(include_str!("../../../config/jr-history.example.toml")).unwrap();
        let defaults = Config::default();
        assert_eq!(format!("{example:?}"), format!("{defaults:?}"));
        assert_eq!(example.listen.port(), 7450);
        assert_eq!(example.grpc_listen.port(), 7451);
        assert_eq!(example.store(), StoreOptions::default());
        assert_eq!(example.api(), HistoryServiceConfig::default());
    }
}
