//! `jr-events` service binary.
//!
//! Wiring only: configuration, structured logging, metrics, the durable queue, three
//! listeners (health, metrics and status over HTTP; webhook intake over HTTP; the gRPC API
//! `jr.events.v1.EventService`), and graceful shutdown of all three. All logic lives in the
//! library (see `docs/components/events.md`).

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::Context as _;
use clap::Parser;
use jr_common::{LogFormat, Readiness, TelemetryConfig};
use jr_events::{
    ClientAuth, ConnectionLimits, EventQueue, EventServiceConfig, EventsService, Mode, Provider,
    QueueOptions, RateLimiter, Secret, ServeOptions, ServingState, TlsConfig, WebhookConfig,
    WebhookListener, WebhookState,
};
use jr_storage::LocalFsStore;
use serde::Deserialize;
use tokio::sync::watch;

/// Webhook gateway for Jenkins.
#[derive(Debug, Parser)]
#[command(version, about)]
struct Cli {
    /// Path to a TOML config file. Without it, built-in defaults are used.
    #[arg(long, env = "JR_EVENTS_CONFIG")]
    config: Option<PathBuf>,
}

/// One `[providers.<name>]` table. A provider without a table is not accepted (404).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProviderConfig {
    /// File holding the webhook secret (GitLab: the secret token). Read once at start-up.
    secret_file: PathBuf,
}

/// The `[providers]` table.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct ProvidersConfig {
    github: Option<ProviderConfig>,
    gitlab: Option<ProviderConfig>,
    gitea: Option<ProviderConfig>,
    bitbucket: Option<ProviderConfig>,
}

impl ProvidersConfig {
    fn load(&self) -> anyhow::Result<HashMap<Provider, Secret>> {
        let mut secrets = HashMap::new();
        for (provider, cfg) in [
            (Provider::GitHub, &self.github),
            (Provider::GitLab, &self.gitlab),
            (Provider::Gitea, &self.gitea),
            (Provider::Bitbucket, &self.bitbucket),
        ] {
            if let Some(cfg) = cfg {
                secrets.insert(provider, read_secret(provider, &cfg.secret_file)?);
            }
        }
        Ok(secrets)
    }
}

fn read_secret(provider: Provider, path: &Path) -> anyhow::Result<Secret> {
    let bytes = std::fs::read(path).with_context(|| {
        format!(
            "reading the {} webhook secret file {}",
            provider.name(),
            path.display()
        )
    })?;
    if readable_by_others(path) {
        // Whoever reads it can sign webhooks; in the adapter's NATIVE stage nothing checks
        // them again.
        tracing::warn!(
            provider = provider.name(),
            path = %path.display(),
            "webhook secret file is readable by group or others; use chmod 600"
        );
    }
    let secret = Secret::new(&bytes);
    anyhow::ensure!(
        !secret.is_empty(),
        "the {} webhook secret file {} is empty",
        provider.name(),
        path.display()
    );
    Ok(secret)
}

/// Whether group or others may read the file (Unix only).
#[cfg(unix)]
fn readable_by_others(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::metadata(path).is_ok_and(|m| m.permissions().mode() & 0o077 != 0)
}

#[cfg(not(unix))]
fn readable_by_others(_path: &Path) -> bool {
    false
}

/// Service configuration. See `config/jr-events.example.toml`.
#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Config {
    /// Address for the HTTP health, metrics and status endpoints.
    listen: SocketAddr,
    /// Address for the gRPC API.
    grpc_listen: SocketAddr,
    /// Address for webhook intake (`POST /webhook/<provider>`).
    webhook_listen: SocketAddr,
    /// Directory for the queue when using the local filesystem backend.
    data_dir: PathBuf,
    /// `text` or `json`.
    log_format: LogFormat,
    /// `observe` (migration stage 1, default) or `deliver`.
    mode: Mode,
    /// Largest webhook body accepted.
    max_payload_bytes: usize,
    /// Time allowed to receive a webhook body.
    webhook_read_timeout_secs: u64,
    /// Most webhooks processed at once.
    max_concurrent_webhooks: usize,
    /// Most connections open on the webhook port.
    max_webhook_connections: usize,
    /// How long after it was accepted a webhook connection can still be read from.
    webhook_connection_timeout_secs: u64,
    /// Most events queued.
    max_queued_events: usize,
    /// Most payload and kept header bytes queued.
    max_queued_bytes: u64,
    /// How long a delivery id is remembered; 0 turns de-duplication off.
    dedupe_window_secs: u64,
    /// Most delivery ids remembered.
    max_dedupe_entries: usize,
    /// Coalescing window for pushes to the same ref; 0 (default) turns coalescing off.
    coalesce_window_secs: u64,
    /// Webhooks per repository and minute; 0 (default) turns the limit off.
    rate_limit_per_repo_per_minute: u32,
    /// Most repositories tracked by the rate limit.
    max_tracked_repos: usize,
    /// Events in flight per subscriber when it asks for 0.
    default_max_in_flight: u32,
    /// Cap on events in flight per subscriber.
    max_in_flight: u32,
    /// Maximum concurrent HTTP/2 streams per gRPC connection.
    grpc_max_concurrent_streams: u32,
    /// Timeout for each storage operation.
    storage_timeout_secs: u64,
    /// After a shutdown signal, how long running calls may take before the process exits.
    shutdown_grace_secs: u64,
    /// How often storage is checked for `/readyz` and gRPC health.
    health_check_interval_secs: u64,
    /// `[providers.<name>]`: accepted providers and their secrets.
    providers: ProvidersConfig,
    /// `[tls]`: TLS and mutual TLS on the gRPC port (off by default).
    tls: TlsConfig,
    /// `[telemetry]`: OpenTelemetry trace export (off by default).
    telemetry: TelemetryConfig,
}

impl Default for Config {
    fn default() -> Self {
        let queue = QueueOptions::default();
        let api = EventServiceConfig::default();
        let hook = WebhookConfig::default();
        let conn = ConnectionLimits::default();
        Self {
            listen: SocketAddr::from(([127, 0, 0, 1], 7440)),
            grpc_listen: SocketAddr::from(([127, 0, 0, 1], 7441)),
            webhook_listen: SocketAddr::from(([127, 0, 0, 1], 7442)),
            data_dir: PathBuf::from("data/jr-events"),
            log_format: LogFormat::Text,
            mode: hook.mode,
            max_payload_bytes: hook.max_payload_bytes,
            webhook_read_timeout_secs: hook.read_timeout.as_secs(),
            max_concurrent_webhooks: hook.max_concurrent,
            max_webhook_connections: conn.max_connections,
            webhook_connection_timeout_secs: conn.max_read_time.as_secs(),
            max_queued_events: queue.max_events,
            max_queued_bytes: queue.max_bytes,
            dedupe_window_secs: queue.dedupe_window.as_secs(),
            max_dedupe_entries: queue.max_dedupe_entries,
            coalesce_window_secs: queue.coalesce_window.as_secs(),
            rate_limit_per_repo_per_minute: 0,
            max_tracked_repos: 10_000,
            default_max_in_flight: api.default_max_in_flight,
            max_in_flight: api.max_in_flight,
            grpc_max_concurrent_streams: api.max_concurrent_streams,
            storage_timeout_secs: queue.storage_timeout.as_secs(),
            shutdown_grace_secs: 30,
            health_check_interval_secs: 5,
            providers: ProvidersConfig::default(),
            tls: TlsConfig::default(),
            telemetry: TelemetryConfig::default(),
        }
    }
}

impl Config {
    fn queue(&self) -> QueueOptions {
        QueueOptions {
            max_events: self.max_queued_events,
            max_bytes: self.max_queued_bytes,
            dedupe_window: Duration::from_secs(self.dedupe_window_secs),
            max_dedupe_entries: self.max_dedupe_entries,
            coalesce_window: Duration::from_secs(self.coalesce_window_secs),
            storage_timeout: Duration::from_secs(self.storage_timeout_secs),
        }
    }

    fn api(&self) -> EventServiceConfig {
        EventServiceConfig {
            default_max_in_flight: self.default_max_in_flight,
            max_in_flight: self.max_in_flight,
            max_ack_sequences: EventServiceConfig::default().max_ack_sequences,
            max_payload_bytes: self.max_payload_bytes,
            max_concurrent_streams: self.grpc_max_concurrent_streams,
            observe_only: self.mode == Mode::Observe,
        }
    }

    fn connections(&self) -> ConnectionLimits {
        ConnectionLimits {
            max_connections: self.max_webhook_connections,
            max_read_time: Duration::from_secs(self.webhook_connection_timeout_secs),
        }
    }

    fn webhook(&self) -> WebhookConfig {
        WebhookConfig {
            max_payload_bytes: self.max_payload_bytes,
            read_timeout: Duration::from_secs(self.webhook_read_timeout_secs),
            max_concurrent: self.max_concurrent_webhooks,
            mode: self.mode,
        }
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let cfg: Config = jr_common::load_config(cli.config.as_deref())?;
    let telemetry = jr_common::init_telemetry_with(cfg.log_format, &cfg.telemetry, "jr-events")?;
    let metrics = jr_common::init_metrics()?;
    jr_events::describe_metrics();
    metrics.spawn_upkeep(Duration::from_secs(5));

    let tls = cfg.tls.load(cfg.grpc_listen)?;
    log_transport_security(&cfg, tls.as_ref());
    let secrets = cfg.providers.load()?;
    let providers = provider_names(&secrets);

    let backend = LocalFsStore::open(&cfg.data_dir)
        .await
        .with_context(|| format!("opening data directory {}", cfg.data_dir.display()))?;
    let queue = EventQueue::open(backend, cfg.queue())
        .await
        .context("opening the event queue")?;
    let service = EventsService::new(queue.clone(), cfg.api());
    let hooks = WebhookState::new(
        queue.clone(),
        secrets,
        RateLimiter::new(cfg.rate_limit_per_repo_per_minute, cfg.max_tracked_repos),
        cfg.webhook(),
    );

    let readiness = Readiness::new();
    let state = ServingState::new(readiness.clone()).await;
    let admin = jr_common::health_router(readiness.clone())
        .merge(metrics.router())
        .merge(jr_events::status_router(queue.clone(), cfg.mode));
    let intake = jr_events::webhook_router(hooks.clone());
    let http_listener = bind(cfg.listen).await?;
    let webhook_listener = WebhookListener::new(bind(cfg.webhook_listen).await?, cfg.connections());
    let grpc_listener = bind(cfg.grpc_listen).await?;

    // One signal stops every server.
    let (stop_tx, stop_rx) = watch::channel(false);
    tokio::spawn({
        let service = service.clone();
        let state = state.clone();
        let hooks = hooks.clone();
        async move {
            jr_common::shutdown::signal().await;
            state.begin_shutdown().await;
            hooks.begin_shutdown();
            service.begin_shutdown();
            stop_tx.send_replace(true);
        }
    });

    // Ready (HTTP /readyz and gRPC health) only while storage answers.
    tokio::spawn(jr_events::run_storage_probe(
        queue,
        state.clone(),
        Duration::from_secs(cfg.health_check_interval_secs),
        stop_rx.clone(),
    ));
    let info = jr_events::info();
    tracing::info!(
        listen = %cfg.listen,
        grpc_listen = %cfg.grpc_listen,
        webhook_listen = %cfg.webhook_listen,
        data_dir = %cfg.data_dir.display(),
        mode = ?cfg.mode,
        providers = ?providers,
        version = %info.version,
        git_commit = %info.git_commit,
        "jr-events started"
    );
    let http = async {
        axum::serve(http_listener, admin)
            .with_graceful_shutdown(stopped(stop_rx.clone()))
            .await
            .context("HTTP server")
    };
    let webhooks = async {
        axum::serve(webhook_listener, intake)
            .with_graceful_shutdown(stopped(stop_rx.clone()))
            .await
            .context("webhook server")
    };
    let grpc = async {
        let options = ServeOptions {
            tls,
            health: Some(state),
        };
        jr_events::serve(grpc_listener, service, options, stopped(stop_rx.clone()))
            .await
            .context("gRPC server")
    };
    let grace = Duration::from_secs(cfg.shutdown_grace_secs);
    let deadline = async {
        stopped(stop_rx.clone()).await;
        tokio::time::sleep(grace).await;
    };
    tokio::select! {
        result = async { tokio::try_join!(http, webhooks, grpc) } => { result?; }
        () = deadline => {
            tracing::warn!(?grace, "calls still running after the shutdown grace period; exiting");
        }
    }
    tracing::info!("jr-events stopped");
    // Send the last spans; bounded so a dead collector can't block exit.
    telemetry.shutdown(Duration::from_secs(5)).await;
    Ok(())
}

/// Names of the configured providers, sorted; warns when there are none.
fn provider_names(secrets: &HashMap<Provider, Secret>) -> Vec<&'static str> {
    if secrets.is_empty() {
        tracing::warn!("no [providers.<name>] configured: every webhook is answered 404");
    }
    let mut names: Vec<&'static str> = secrets.keys().map(|p| p.name()).collect();
    names.sort_unstable();
    names
}

/// Logs how each port is protected, loudly when it is not.
fn log_transport_security(cfg: &Config, tls: Option<&jr_events::TlsSettings>) {
    match tls {
        None if !cfg.grpc_listen.ip().is_loopback() => tracing::warn!(
            grpc_listen = %cfg.grpc_listen,
            "INSECURE: gRPC is plaintext on a non-loopback address (allow_plaintext = true). \
             Anyone who can reach this port can read and acknowledge (delete) queued webhooks. \
             Configure [tls] with client_ca_file."
        ),
        None => tracing::info!("gRPC is plaintext on a loopback address"),
        Some(t) if t.client_auth() == ClientAuth::None => tracing::warn!(
            "gRPC uses TLS without client certificates: any client that reaches this port can \
             read and acknowledge (delete) queued webhooks. Set [tls] client_ca_file for mutual TLS."
        ),
        Some(_) => tracing::info!("gRPC uses mutual TLS"),
    }
    if !cfg.webhook_listen.ip().is_loopback() {
        tracing::info!(
            webhook_listen = %cfg.webhook_listen,
            "webhook intake is plain HTTP; terminate TLS in front of it (ingress or proxy)"
        );
    }
}

async fn bind(addr: SocketAddr) -> anyhow::Result<tokio::net::TcpListener> {
    tokio::net::TcpListener::bind(addr)
        .await
        .with_context(|| format!("binding {addr}"))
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
            toml::from_str(include_str!("../../../config/jr-events.example.toml")).unwrap();
        let defaults = Config::default();
        assert_eq!(format!("{example:?}"), format!("{defaults:?}"));
        assert_eq!(example.listen.port(), 7440);
        assert_eq!(example.grpc_listen.port(), 7441);
        assert_eq!(example.webhook_listen.port(), 7442);
        assert_eq!(example.queue(), QueueOptions::default());
        assert_eq!(example.api(), EventServiceConfig::default());
        assert_eq!(example.webhook(), WebhookConfig::default());
        assert_eq!(example.connections(), ConnectionLimits::default());
    }

    #[test]
    fn secrets_are_read_and_checked() {
        let dir = tempfile::tempdir().unwrap();
        let good = dir.path().join("gh");
        std::fs::write(&good, "s3cret\n").unwrap();
        let empty = dir.path().join("empty");
        std::fs::write(&empty, "\n").unwrap();
        let providers = ProvidersConfig {
            github: Some(ProviderConfig {
                secret_file: good.clone(),
            }),
            ..ProvidersConfig::default()
        };
        let secrets = providers.load().unwrap();
        assert_eq!(secrets.len(), 1);
        assert!(secrets.contains_key(&Provider::GitHub));
        let bad = ProvidersConfig {
            gitlab: Some(ProviderConfig { secret_file: empty }),
            ..ProvidersConfig::default()
        };
        assert!(bad.load().unwrap_err().to_string().contains("empty"));
        let missing = ProvidersConfig {
            gitea: Some(ProviderConfig {
                secret_file: dir.path().join("nope"),
            }),
            ..ProvidersConfig::default()
        };
        assert!(missing.load().is_err());
    }

    #[cfg(unix)]
    #[test]
    fn shared_secret_files_are_noticed() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("secret");
        std::fs::write(&path, "s3cret").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(readable_by_others(&path));
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert!(!readable_by_others(&path));
        assert!(!readable_by_others(&dir.path().join("missing")));
    }
}
