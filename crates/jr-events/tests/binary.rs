//! The real `jr-events` binary, started the way an operator starts it: a config file with a
//! provider secret, the HTTP health, metrics and status endpoints, a signed webhook on the
//! intake port, the event delivered over gRPC, then `SIGTERM` with a subscriber still connected
//! and a clean exit. Also checks that bad configuration stops start-up with an error instead of
//! running half-configured.

// Test failures report by panicking.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
#![cfg(unix)]

mod common;

use std::net::{SocketAddr, TcpListener};
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

use common::{A, B, get, post_github, push_body};
use jr_proto::events::v1 as pb;
use pb::event_service_client::EventServiceClient;

const BIN: &str = env!("CARGO_BIN_EXE_jr-events");
const SECRET: &[u8] = b"binary-test-secret";

/// A free loopback port. Another process could take it before the binary binds it; that is
/// rare enough for a test, and fails loudly (start-up error), not silently.
fn free_addr() -> SocketAddr {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
}

fn command(config: &Path) -> Command {
    let mut cmd = Command::new(BIN);
    cmd.arg("--config")
        .arg(config)
        // Keep trace export off whatever the developer's shell has set.
        .env_remove("OTEL_EXPORTER_OTLP_ENDPOINT")
        .env_remove("JR_EVENTS_CONFIG");
    cmd
}

/// Runs the binary to completion with `config_text`; for configs that must fail fast.
fn run_with(config_text: &str) -> Output {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("jr-events.toml");
    std::fs::write(&config, config_text).unwrap();
    command(&config).stdin(Stdio::null()).output().unwrap()
}

/// Waits for the child to exit, at most `limit`.
async fn wait_exit(child: &mut Child, limit: Duration) -> std::process::ExitStatus {
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return status;
        }
        if start.elapsed() > limit {
            let _ = child.kill();
            panic!("jr-events did not exit within {limit:?}");
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Kills the child if the test fails before it exits, so no stray server is left running.
struct KillOnDrop(Child);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[tokio::test]
async fn starts_serves_and_stops_on_sigterm() {
    let dir = tempfile::tempdir().unwrap();
    let http = free_addr();
    let grpc = free_addr();
    let hooks = free_addr();
    let secret = dir.path().join("github-secret");
    std::fs::write(&secret, [SECRET, b"\n"].concat()).unwrap();
    let config = dir.path().join("jr-events.toml");
    std::fs::write(
        &config,
        format!(
            "listen = \"{http}\"\n\
             grpc_listen = \"{grpc}\"\n\
             webhook_listen = \"{hooks}\"\n\
             data_dir = \"{}\"\n\
             mode = \"deliver\"\n\
             health_check_interval_secs = 1\n\
             shutdown_grace_secs = 5\n\
             [providers]\n\
             github = {{ secret_file = \"{}\" }}\n",
            dir.path().join("data").display(),
            secret.display()
        ),
    )
    .unwrap();

    let child = command(&config)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut child = KillOnDrop(child);

    // Ready once storage has answered the first probe.
    let start = Instant::now();
    loop {
        let ready = match tokio::net::TcpStream::connect(http).await {
            Ok(_) => get(http, "/readyz").await.status == 200,
            Err(_) => false,
        };
        if ready {
            break;
        }
        if let Some(status) = child.0.try_wait().unwrap() {
            panic!("jr-events exited during start-up: {status}");
        }
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "/readyz not 200 within 20 s"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(get(http, "/healthz").await.status, 200);
    let metrics = get(http, "/metrics").await;
    assert_eq!(metrics.status, 200);
    assert!(
        metrics.body.contains("# TYPE"),
        "no Prometheus metrics in /metrics"
    );

    // A signed webhook is accepted on the intake port and stored on disk.
    let body = push_body("o/r", "refs/heads/main", A, B);
    let resp = post_github(hooks, SECRET, "bin-1", &body).await;
    assert_eq!(resp.status, 202, "{resp:?}");
    assert!(
        dir.path()
            .join("data/events/q/00000000000000000001")
            .is_file()
    );
    let status: serde_json::Value = serde_json::from_str(&get(http, "/status").await.body).unwrap();
    assert_eq!(status["mode"], "deliver");
    assert_eq!(status["queued"], 1);

    // The adapter's side: subscribe over gRPC and receive the event.
    let mut client = EventServiceClient::connect(format!("http://{grpc}"))
        .await
        .unwrap();
    let mut stream = client
        .subscribe(pb::SubscribeRequest { max_in_flight: 0 })
        .await
        .unwrap()
        .into_inner();
    let ev = tokio::time::timeout(Duration::from_secs(5), stream.message())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(ev.payload, body);
    assert!(!ev.observe_only);

    // SIGTERM with the stream still open: every server stops and the process exits cleanly.
    let status = Command::new("kill")
        .args(["-TERM", &child.0.id().to_string()])
        .status()
        .unwrap();
    assert!(status.success());
    let exit = wait_exit(&mut child.0, Duration::from_secs(15)).await;
    assert!(
        exit.success(),
        "jr-events exit status after SIGTERM: {exit}"
    );
    // The unacknowledged event is still stored for the next start.
    assert!(
        dir.path()
            .join("data/events/q/00000000000000000001")
            .is_file()
    );
}

#[test]
fn unknown_config_key_refuses_to_start() {
    let out = run_with("listen = \"127.0.0.1:0\"\nnot_a_setting = 1\n");
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("not_a_setting"), "stderr: {stderr}");
}

#[test]
fn unknown_provider_key_refuses_to_start() {
    let out = run_with("[providers]\nsvn = { secret_file = \"x\" }\n");
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("svn"), "stderr: {stderr}");
}

#[test]
fn plaintext_on_non_loopback_refuses_to_start() {
    let out = run_with("listen = \"127.0.0.1:0\"\ngrpc_listen = \"0.0.0.0:0\"\n");
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("allow_plaintext"), "stderr: {stderr}");
}

#[test]
fn missing_or_empty_secret_refuses_to_start() {
    let dir = tempfile::tempdir().unwrap();
    let empty = dir.path().join("empty");
    std::fs::write(&empty, "\n").unwrap();
    for (file, expect) in [
        (dir.path().join("missing"), "secret file"),
        (empty, "is empty"),
    ] {
        let out = run_with(&format!(
            "listen = \"127.0.0.1:0\"\ngrpc_listen = \"127.0.0.1:0\"\n\
             webhook_listen = \"127.0.0.1:0\"\ndata_dir = \"{}\"\n\
             [providers]\ngithub = {{ secret_file = \"{}\" }}\n",
            dir.path().join("data").display(),
            file.display()
        ));
        assert!(!out.status.success());
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains(expect), "stderr: {stderr}");
    }
}
