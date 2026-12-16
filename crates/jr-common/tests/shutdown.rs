//! `shutdown::signal` waits until the process gets `SIGTERM`, then completes.
//!
//! This is its own test binary because it sends `SIGTERM` to the whole test process.

// Test failures report by panicking.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
#![cfg(unix)]

use std::time::Duration;

use tokio::signal::unix::{SignalKind, signal};

#[tokio::test]
async fn completes_on_sigterm_and_not_before() {
    // Install a SIGTERM handler before anything else, so the signal can never take the default
    // action (killing the test runner) even if `shutdown::signal` has not registered yet.
    let mut guard = signal(SignalKind::terminate()).unwrap();

    let waiter = tokio::spawn(jr_common::shutdown::signal());

    // Let the task register its own listeners. With no signal sent it must still be waiting.
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!waiter.is_finished(), "returned without any signal");

    let status = std::process::Command::new("kill")
        .args(["-TERM", &std::process::id().to_string()])
        .status()
        .unwrap();
    assert!(status.success());

    tokio::time::timeout(Duration::from_secs(5), waiter)
        .await
        .expect("did not complete within 5 s of SIGTERM")
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), guard.recv())
        .await
        .expect("guard listener did not see SIGTERM");
}
