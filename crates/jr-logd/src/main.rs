//! `jr-logd` service binary.
//!
//! Wiring only: configuration, structured logging, metrics, storage set-up, the gRPC API
//! (`jr.logd.v1.LogService`) on its own port, health and metrics endpoints over HTTP, and
//! graceful shutdown of both servers. All logic lives in the library
//! (see `docs/components/logd.md`).

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::Context as _;
use clap::Parser;
use jr_common::{LogFormat, Readiness, TelemetryConfig};
use jr_logd::{
    ClientAuth, LogServiceConfig, LogStore, LogStoreOptions, LogdService, ServeOptions,
    ServingState, TlsConfig, TokenKey,
};
use jr_storage::LocalFsStore;
use serde::Deserialize;
use tokio::sync::watch;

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
    /// Address for the HTTP health and metrics endpoints.
    listen: SocketAddr,
    /// Address for the gRPC API.
    grpc_listen: SocketAddr,
    /// Directory for log data when using the local filesystem backend.
    data_dir: PathBuf,
    /// `text` or `json`.
    log_format: LogFormat,
    /// Uncompressed bytes per segment.
    segment_size: usize,
    /// zstd level.
    compression_level: i32,
    /// File holding the write-token signing key (at least 32 bytes). Without it, a random key
    /// is generated at start-up and tokens do not survive a restart.
    token_key_file: Option<PathBuf>,
    /// Lifetime of write tokens.
    token_ttl_secs: u64,
    /// Maximum bytes in one `Append` message.
    max_append_message_bytes: usize,
    /// Server cap on bytes returned by one `Read`.
    max_read_bytes: usize,
    /// Maximum logs held in memory at once.
    max_open_logs: usize,
    /// Maximum concurrent `Tail` streams.
    max_tail_streams: usize,
    /// Maximum bytes in one `Tail` message.
    tail_chunk_bytes: usize,
    /// A `Tail` with no new bytes for this long ends; the caller resumes.
    tail_idle_timeout_secs: u64,
    /// An `Append` stream idle for this long fails.
    append_idle_timeout_secs: u64,
    /// Timeout for each storage operation.
    storage_timeout_secs: u64,
    /// Maximum concurrent HTTP/2 streams per gRPC connection.
    grpc_max_concurrent_streams: u32,
    /// Unflushed bytes of an open `Append` stream become readable within about this long.
    flush_interval_ms: u64,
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
        let opts = LogStoreOptions::default();
        let api = LogServiceConfig::default();
        Self {
            listen: SocketAddr::from(([127, 0, 0, 1], 7410)),
            grpc_listen: SocketAddr::from(([127, 0, 0, 1], 7411)),
            data_dir: PathBuf::from("data/jr-logd"),
            log_format: LogFormat::Text,
            segment_size: opts.segment_size,
            compression_level: opts.compression_level,
            token_key_file: None,
            token_ttl_secs: api.token_ttl.as_secs(),
            max_append_message_bytes: api.max_append_message_bytes,
            max_read_bytes: api.max_read_bytes,
            max_open_logs: api.max_open_logs,
            max_tail_streams: api.max_tail_streams,
            tail_chunk_bytes: api.tail_chunk_bytes,
            tail_idle_timeout_secs: api.tail_idle_timeout.as_secs(),
            append_idle_timeout_secs: api.append_idle_timeout.as_secs(),
            storage_timeout_secs: api.storage_timeout.as_secs(),
            grpc_max_concurrent_streams: api.max_concurrent_streams,
            flush_interval_ms: u64::try_from(api.flush_interval.as_millis()).unwrap_or(u64::MAX),
            shutdown_grace_secs: 30,
            health_check_interval_secs: 5,
            tls: TlsConfig::default(),
            telemetry: TelemetryConfig::default(),
        }
    }
}

impl Config {
    fn api(&self) -> LogServiceConfig {
        LogServiceConfig {
            token_ttl: Duration::from_secs(self.token_ttl_secs),
            max_append_message_bytes: self.max_append_message_bytes,
            max_read_bytes: self.max_read_bytes,
            max_open_logs: self.max_open_logs,
            max_tail_streams: self.max_tail_streams,
            tail_chunk_bytes: self.tail_chunk_bytes,
            tail_idle_timeout: Duration::from_secs(self.tail_idle_timeout_secs),
            append_idle_timeout: Duration::from_secs(self.append_idle_timeout_secs),
            storage_timeout: Duration::from_secs(self.storage_timeout_secs),
            max_concurrent_streams: self.grpc_max_concurrent_streams,
            flush_interval: Duration::from_millis(self.flush_interval_ms),
        }
    }
}

fn load_token_key(path: Option<&Path>) -> anyhow::Result<TokenKey> {
    let Some(path) = path else {
        tracing::warn!(
            "no token_key_file configured: using a random key; write tokens will not survive a restart"
        );
        return Ok(TokenKey::random()?);
    };
    warn_if_shared(path);
    let mut bytes = std::fs::read(path)
        .with_context(|| format!("reading token key file {}", path.display()))?;
    // Allow a trailing newline from editors and `echo`.
    while bytes.last().is_some_and(u8::is_ascii_whitespace) {
        bytes.pop();
    }
    TokenKey::new(&bytes).with_context(|| format!("token key file {}", path.display()))
}

/// Warns when a secret file can be read by group or others (Unix only).
#[cfg(unix)]
fn warn_if_shared(path: &Path) {
    use std::os::unix::fs::PermissionsExt as _;
    if let Ok(meta) = std::fs::metadata(path) {
        if meta.permissions().mode() & 0o077 != 0 {
            tracing::warn!(
                path = %path.display(),
                "token key file is readable by group or others; use chmod 600"
            );
        }
    }
}

#[cfg(not(unix))]
fn warn_if_shared(_path: &Path) {}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let cfg: Config = jr_common::load_config(cli.config.as_deref())?;
    let telemetry = jr_common::init_telemetry_with(cfg.log_format, &cfg.telemetry, "jr-logd")?;
    let metrics = jr_common::init_metrics()?;
    jr_logd::describe_metrics();
    metrics.spawn_upkeep(Duration::from_secs(5));

    let tls = cfg.tls.load(cfg.grpc_listen)?;
    match &tls {
        None if !cfg.grpc_listen.ip().is_loopback() => tracing::warn!(
            grpc_listen = %cfg.grpc_listen,
            "INSECURE: gRPC is plaintext on a non-loopback address (allow_plaintext = true). \
             Anyone who can reach this port can read and delete logs. Configure [tls]."
        ),
        None => tracing::info!("gRPC is plaintext on a loopback address"),
        Some(t) => {
            if let Some(warning) = tls_warning(t.client_auth()) {
                tracing::warn!(client_auth = ?t.client_auth(), "{warning}");
            } else {
                tracing::info!(client_auth = ?t.client_auth(), "gRPC uses TLS");
            }
        }
    }
    let key = load_token_key(cfg.token_key_file.as_deref())?;
    let store = LocalFsStore::open(&cfg.data_dir)
        .await
        .with_context(|| format!("opening data directory {}", cfg.data_dir.display()))?;
    let logs = LogStore::new(
        store,
        LogStoreOptions {
            segment_size: cfg.segment_size,
            compression_level: cfg.compression_level,
        },
    );
    let service = LogdService::new(logs.clone(), cfg.api(), key);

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
            service.stop_streams();
            stop_tx.send_replace(true);
        }
    });

    // Ready (HTTP /readyz and gRPC health) only while storage answers.
    let api = cfg.api();
    tokio::spawn(jr_logd::run_storage_probe(
        logs,
        state.clone(),
        Duration::from_secs(cfg.health_check_interval_secs),
        api.storage_timeout,
        stop_rx.clone(),
    ));
    let info = jr_logd::info();
    tracing::info!(
        listen = %cfg.listen,
        grpc_listen = %cfg.grpc_listen,
        data_dir = %cfg.data_dir.display(),
        version = %info.version,
        git_commit = %info.git_commit,
        "jr-logd started"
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
        jr_logd::serve(grpc_listener, service, options, stopped(stop_rx.clone()))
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
    tracing::info!("jr-logd stopped");
    // Send the last spans; bounded so a dead collector can't block exit.
    telemetry.shutdown(Duration::from_secs(5)).await;
    Ok(())
}

/// Completes once the stop flag is set (or its sender is gone).
async fn stopped(mut rx: watch::Receiver<bool>) {
    let _ = rx.wait_for(|stop| *stop).await;
}

/// The startup warning for a TLS mode that lets any client in, or `None`.
///
/// Without `client_ca_file`, TLS only encrypts: every caller that reaches the port can mint
/// write tokens, read and delete logs. That is a documented mode, but it must not start
/// quietly, as plaintext on a non-loopback address does not.
fn tls_warning(client_auth: ClientAuth) -> Option<&'static str> {
    match client_auth {
        ClientAuth::None => Some(
            "gRPC uses TLS without client certificates: any client that reaches this port can \
             get write tokens, read and delete logs. Set [tls] client_ca_file for mutual TLS.",
        ),
        ClientAuth::Required | ClientAuth::ControlPlane => None,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn tls_without_client_certificates_warns() {
        use super::{ClientAuth, tls_warning};
        assert!(tls_warning(ClientAuth::None).is_some_and(|w| w.contains("client_ca_file")));
        assert_eq!(tls_warning(ClientAuth::Required), None);
        assert_eq!(tls_warning(ClientAuth::ControlPlane), None);
    }

    use super::*;

    fn parse(text: &str) -> Config {
        toml::from_str(text).unwrap()
    }

    #[test]
    fn example_config_lists_the_defaults() {
        let example = parse(include_str!("../../../config/jr-logd.example.toml"));
        let defaults = Config::default();
        assert_eq!(format!("{example:?}"), format!("{defaults:?}"));
    }

    #[test]
    fn container_config_is_valid() {
        let c = parse(include_str!("../../../config/jr-logd.container.toml"));
        assert_eq!(c.grpc_listen.port(), 7411);
        assert_eq!(c.listen.port(), 7410);
        assert_eq!(c.api(), Config::default().api());
        assert!(c.tls.allow_plaintext, "compose runs without certificates");
        assert!(c.tls.load(c.grpc_listen).unwrap().is_none());
    }
}
