//! `jr-artifacts` service binary.
//!
//! Wiring only: configuration, structured logging, metrics, storage set-up, the gRPC API
//! (`jr.artifacts.v1.ArtifactService`) on its own port, health and metrics endpoints over
//! HTTP, and graceful shutdown of both servers. All logic lives in the library
//! (see `docs/components/artifacts.md`).

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::Context as _;
use clap::Parser;
use jr_artifacts::{
    ArtifactServiceConfig, ArtifactStore, ArtifactStoreOptions, ArtifactsService, ClientAuth,
    ServeOptions, ServingState, TlsConfig, TokenKey,
};
use jr_common::{LogFormat, Readiness, TelemetryConfig};
use jr_storage::LocalFsStore;
use serde::Deserialize;
use tokio::sync::watch;

/// Artifact storage service for Jenkins builds.
#[derive(Debug, Parser)]
#[command(version, about)]
struct Cli {
    /// Path to a TOML config file. Without it, built-in defaults are used.
    #[arg(long, env = "JR_ARTIFACTS_CONFIG")]
    config: Option<PathBuf>,
}

/// Service configuration. See `config/jr-artifacts.example.toml`.
#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Config {
    /// Address for the HTTP health and metrics endpoints.
    listen: SocketAddr,
    /// Address for the gRPC API.
    grpc_listen: SocketAddr,
    /// Directory for artifact data when using the local filesystem backend.
    data_dir: PathBuf,
    /// `text` or `json`.
    log_format: LogFormat,
    /// Bytes per stored chunk.
    chunk_bytes: usize,
    /// Largest file accepted.
    max_file_bytes: u64,
    /// Most files in one build's archive.
    max_files_per_build: usize,
    /// Most uploads named by one `Commit`.
    max_commit_uploads: usize,
    /// File holding the write-token signing key (at least 32 bytes). Without it, a random key
    /// is generated at start-up and tokens do not survive a restart.
    token_key_file: Option<PathBuf>,
    /// Lifetime of write tokens.
    token_ttl_secs: u64,
    /// Maximum bytes in one `Upload` message.
    max_upload_message_bytes: usize,
    /// Maximum bytes in one `Read` message.
    read_message_bytes: usize,
    /// Server cap on entries in one `List` page.
    max_list_entries: usize,
    /// Maximum concurrent `Upload` streams.
    max_concurrent_uploads: usize,
    /// Maximum concurrent `Read` streams.
    max_concurrent_reads: usize,
    /// Maximum concurrent HTTP/2 streams per gRPC connection.
    grpc_max_concurrent_streams: u32,
    /// An `Upload` stream idle for this long fails.
    upload_idle_timeout_secs: u64,
    /// A `Read` client that takes nothing for this long is dropped.
    read_idle_timeout_secs: u64,
    /// Timeout for each storage operation.
    storage_timeout_secs: u64,
    /// After a shutdown signal, how long running calls may take before the process exits.
    shutdown_grace_secs: u64,
    /// How often storage is checked for `/readyz` and gRPC health.
    health_check_interval_secs: u64,
    /// An upload not committed for this long is deleted. Raised to `token_ttl_secs` if lower.
    upload_gc_ttl_secs: u64,
    /// Time between two sweeps for uncommitted uploads. 0 turns the collector off.
    upload_gc_interval_secs: u64,
    /// `[tls]`: TLS and mutual TLS on the gRPC port (off by default).
    tls: TlsConfig,
    /// `[telemetry]`: OpenTelemetry trace export (off by default).
    telemetry: TelemetryConfig,
}

impl Default for Config {
    fn default() -> Self {
        let store = ArtifactStoreOptions::default();
        let api = ArtifactServiceConfig::default();
        Self {
            listen: SocketAddr::from(([127, 0, 0, 1], 7420)),
            grpc_listen: SocketAddr::from(([127, 0, 0, 1], 7421)),
            data_dir: PathBuf::from("data/jr-artifacts"),
            log_format: LogFormat::Text,
            chunk_bytes: store.chunk_bytes,
            max_file_bytes: store.max_file_bytes,
            max_files_per_build: store.max_files_per_build,
            max_commit_uploads: store.max_commit_uploads,
            token_key_file: None,
            token_ttl_secs: api.token_ttl.as_secs(),
            max_upload_message_bytes: api.max_upload_message_bytes,
            read_message_bytes: api.read_message_bytes,
            max_list_entries: api.max_list_entries,
            max_concurrent_uploads: api.max_concurrent_uploads,
            max_concurrent_reads: api.max_concurrent_reads,
            grpc_max_concurrent_streams: api.max_concurrent_streams,
            upload_idle_timeout_secs: api.upload_idle_timeout.as_secs(),
            read_idle_timeout_secs: api.read_idle_timeout.as_secs(),
            storage_timeout_secs: store.storage_timeout.as_secs(),
            shutdown_grace_secs: 30,
            health_check_interval_secs: 5,
            upload_gc_ttl_secs: jr_artifacts::DEFAULT_UPLOAD_GC_TTL.as_secs(),
            upload_gc_interval_secs: jr_artifacts::DEFAULT_UPLOAD_GC_INTERVAL.as_secs(),
            tls: TlsConfig::default(),
            telemetry: TelemetryConfig::default(),
        }
    }
}

impl Config {
    fn store(&self) -> ArtifactStoreOptions {
        ArtifactStoreOptions {
            chunk_bytes: self.chunk_bytes,
            max_file_bytes: self.max_file_bytes,
            max_files_per_build: self.max_files_per_build,
            max_commit_uploads: self.max_commit_uploads,
            storage_timeout: Duration::from_secs(self.storage_timeout_secs),
        }
    }

    /// The upload collector's TTL and interval, or `None` when it is off. The TTL is never
    /// shorter than a write token's lifetime, so an upload is not deleted while its token can
    /// still be used to send more files for the same `Commit`.
    fn upload_gc(&self) -> Option<(Duration, Duration)> {
        if self.upload_gc_interval_secs == 0 {
            return None;
        }
        let ttl = self.upload_gc_ttl_secs.max(self.token_ttl_secs);
        Some((
            Duration::from_secs(ttl),
            Duration::from_secs(self.upload_gc_interval_secs),
        ))
    }

    fn api(&self) -> ArtifactServiceConfig {
        ArtifactServiceConfig {
            token_ttl: Duration::from_secs(self.token_ttl_secs),
            max_upload_message_bytes: self.max_upload_message_bytes,
            read_message_bytes: self.read_message_bytes,
            max_list_entries: self.max_list_entries,
            max_concurrent_uploads: self.max_concurrent_uploads,
            max_concurrent_reads: self.max_concurrent_reads,
            upload_idle_timeout: Duration::from_secs(self.upload_idle_timeout_secs),
            read_idle_timeout: Duration::from_secs(self.read_idle_timeout_secs),
            max_concurrent_streams: self.grpc_max_concurrent_streams,
        }
    }
}

/// The startup warning for a TLS mode that lets any client in, or `None`.
///
/// Without `client_ca_file`, TLS only encrypts: every caller that reaches the port can mint
/// write tokens, read, overwrite and delete artifacts. That is a documented mode, but it must
/// not start quietly, as plaintext on a non-loopback address does not.
fn tls_warning(client_auth: ClientAuth) -> Option<&'static str> {
    match client_auth {
        ClientAuth::None => Some(
            "gRPC uses TLS without client certificates: any client that reaches this port can \
             get write tokens, read, overwrite and delete artifacts. Set [tls] client_ca_file \
             for mutual TLS.",
        ),
        ClientAuth::Required | ClientAuth::ControlPlane => None,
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
    let telemetry = jr_common::init_telemetry_with(cfg.log_format, &cfg.telemetry, "jr-artifacts")?;
    let metrics = jr_common::init_metrics()?;
    jr_artifacts::describe_metrics();
    metrics.spawn_upkeep(Duration::from_secs(5));

    let tls = cfg.tls.load(cfg.grpc_listen)?;
    match &tls {
        None if !cfg.grpc_listen.ip().is_loopback() => tracing::warn!(
            grpc_listen = %cfg.grpc_listen,
            "INSECURE: gRPC is plaintext on a non-loopback address (allow_plaintext = true). \
             Anyone who can reach this port can read and delete artifacts. Configure [tls]."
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
    let backend = LocalFsStore::open(&cfg.data_dir)
        .await
        .with_context(|| format!("opening data directory {}", cfg.data_dir.display()))?;
    let store = ArtifactStore::new(backend, cfg.store());
    let service = ArtifactsService::new(store.clone(), cfg.api(), key);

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

    // Uncommitted uploads are deleted after a TTL; the task stops with the servers.
    spawn_upload_gc(&cfg, &store, &stop_rx);

    // Ready (HTTP /readyz and gRPC health) only while storage answers.
    tokio::spawn(jr_artifacts::run_storage_probe(
        store,
        state.clone(),
        Duration::from_secs(cfg.health_check_interval_secs),
        Duration::from_secs(cfg.storage_timeout_secs.max(1)),
        stop_rx.clone(),
    ));
    let info = jr_artifacts::info();
    tracing::info!(
        listen = %cfg.listen,
        grpc_listen = %cfg.grpc_listen,
        data_dir = %cfg.data_dir.display(),
        version = %info.version,
        git_commit = %info.git_commit,
        "jr-artifacts started"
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
        jr_artifacts::serve(grpc_listener, service, options, stopped(stop_rx.clone()))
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
    tracing::info!("jr-artifacts stopped");
    // Send the last spans; bounded so a dead collector can't block exit.
    telemetry.shutdown(Duration::from_secs(5)).await;
    Ok(())
}

/// Starts the uncommitted-upload collector unless `upload_gc_interval_secs = 0`.
fn spawn_upload_gc(
    cfg: &Config,
    store: &ArtifactStore<LocalFsStore>,
    stop: &watch::Receiver<bool>,
) {
    let Some((ttl, interval)) = cfg.upload_gc() else {
        tracing::info!("uncommitted-upload collector off (upload_gc_interval_secs = 0)");
        return;
    };
    if cfg.upload_gc_ttl_secs < cfg.token_ttl_secs {
        tracing::warn!(
            upload_gc_ttl_secs = cfg.upload_gc_ttl_secs,
            token_ttl_secs = cfg.token_ttl_secs,
            "upload_gc_ttl_secs is shorter than token_ttl_secs; using token_ttl_secs"
        );
    }
    tracing::info!(?ttl, ?interval, "uncommitted-upload collector on");
    tokio::spawn(jr_artifacts::run_upload_gc(
        store.clone(),
        ttl,
        interval,
        stop.clone(),
    ));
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
            toml::from_str(include_str!("../../../config/jr-artifacts.example.toml")).unwrap();
        let defaults = Config::default();
        assert_eq!(format!("{example:?}"), format!("{defaults:?}"));
        assert_eq!(example.store(), defaults.store());
        assert_eq!(example.api(), defaults.api());
        assert_eq!(example.upload_gc(), defaults.upload_gc());
    }

    #[test]
    fn tls_without_client_certificates_warns() {
        assert!(tls_warning(ClientAuth::None).is_some_and(|w| w.contains("client_ca_file")));
        assert_eq!(tls_warning(ClientAuth::Required), None);
        assert_eq!(tls_warning(ClientAuth::ControlPlane), None);
    }

    #[test]
    fn upload_gc_defaults_off_switch_and_ttl_floor() {
        let defaults = Config::default();
        assert_eq!(
            defaults.upload_gc(),
            Some((Duration::from_secs(86_400), Duration::from_secs(3_600)))
        );
        // A config written before the collector existed still loads, with the defaults.
        let old: Config = toml::from_str("token_ttl_secs = 900").unwrap();
        assert_eq!(old.upload_gc(), defaults.upload_gc());

        let off: Config = toml::from_str("upload_gc_interval_secs = 0").unwrap();
        assert_eq!(off.upload_gc(), None);

        let short: Config =
            toml::from_str("upload_gc_ttl_secs = 10\ntoken_ttl_secs = 900").unwrap();
        assert_eq!(
            short.upload_gc().map(|(ttl, _)| ttl),
            Some(Duration::from_secs(900))
        );
    }
}
