//! The real `jr-history` binary, started the way an operator starts it: a config file,
//! the HTTP health and metrics endpoints, the gRPC API, then `SIGTERM` and a clean exit. Also
//! checks that bad configuration stops start-up with an error instead of running
//! half-configured.

// Test failures report by panicking.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
#![cfg(unix)]

use std::net::{SocketAddr, TcpListener};
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

use jr_proto::history::v1 as pb;
use pb::history_service_client::HistoryServiceClient;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

const BIN: &str = env!("CARGO_BIN_EXE_jr-history");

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
        .env_remove("JR_HISTORY_CONFIG");
    cmd
}

/// Runs the binary to completion with `config_text`; for configs that must fail fast.
fn run_with(config_text: &str) -> Output {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("jr-history.toml");
    std::fs::write(&config, config_text).unwrap();
    command(&config).stdin(Stdio::null()).output().unwrap()
}

/// `GET path` over plain HTTP/1.1; returns the status code and body.
async fn http_get(addr: SocketAddr, path: &str) -> Option<(u16, String)> {
    let mut stream = tokio::net::TcpStream::connect(addr).await.ok()?;
    let request = format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await.ok()?;
    let mut response = String::new();
    stream.read_to_string(&mut response).await.ok()?;
    let status = response.split(' ').nth(1)?.parse().ok()?;
    let body = response.split("\r\n\r\n").nth(1).unwrap_or("").to_owned();
    Some((status, body))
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
            panic!("jr-history did not exit within {limit:?}");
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
    let config = dir.path().join("jr-history.toml");
    std::fs::write(
        &config,
        format!(
            "listen = \"{http}\"\n\
             grpc_listen = \"{grpc}\"\n\
             data_dir = \"{}\"\n\
             health_check_interval_secs = 1\n\
             shutdown_grace_secs = 5\n",
            dir.path().join("data").display()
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
        if let Some((200, _)) = http_get(http, "/readyz").await {
            break;
        }
        if let Some(status) = child.0.try_wait().unwrap() {
            panic!("jr-history exited during start-up: {status}");
        }
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "/readyz not 200 within 20 s"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(http_get(http, "/healthz").await.unwrap().0, 200);
    let (status, body) = http_get(http, "/metrics").await.unwrap();
    assert_eq!(status, 200);
    assert!(body.contains("# TYPE"), "no Prometheus metrics in /metrics");

    // The gRPC API answers on its own port, and data lands on disk.
    let mut client = HistoryServiceClient::connect(format!("http://{grpc}"))
        .await
        .unwrap();
    client
        .put_build(pb::PutBuildRequest {
            build: Some(pb::BuildSummary {
                job: "abc".into(),
                number: 1,
                display_name: "#1".into(),
                ..pb::BuildSummary::default()
            }),
        })
        .await
        .unwrap();
    // sha256("abc") = ba7816bf..., the job's directory under hist/v1/<first two hex digits>.
    let job_dir = dir
        .path()
        .join("data/hist/v1/ba/ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    assert!(job_dir.join("head").is_file());
    assert!(job_dir.join("c/00000000").is_file());
    let ready = client
        .is_ready(pb::IsReadyRequest {})
        .await
        .unwrap()
        .into_inner();
    assert!(ready.ready);

    // SIGTERM: both servers stop and the process exits with success.
    let status = Command::new("kill")
        .args(["-TERM", &child.0.id().to_string()])
        .status()
        .unwrap();
    assert!(status.success());
    let exit = wait_exit(&mut child.0, Duration::from_secs(15)).await;
    assert!(
        exit.success(),
        "jr-history exit status after SIGTERM: {exit}"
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
fn plaintext_on_non_loopback_refuses_to_start() {
    let out = run_with("listen = \"127.0.0.1:0\"\ngrpc_listen = \"0.0.0.0:0\"\n");
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("allow_plaintext"), "stderr: {stderr}");
}

#[test]
fn client_ca_without_certificate_refuses_to_start() {
    let out = run_with(
        "listen = \"127.0.0.1:0\"\ngrpc_listen = \"127.0.0.1:0\"\n[tls]\nclient_ca_file = \"ca.pem\"\n",
    );
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("client_ca_file"), "stderr: {stderr}");
}
