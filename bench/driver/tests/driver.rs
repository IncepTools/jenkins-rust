//! The driver against a local fake Jenkins (axum on 127.0.0.1). No real Jenkins, no network.

// Test failures report by panicking.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::case_sensitive_file_extension_comparisons,
    clippy::cast_possible_truncation
)]

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use jr_bench_driver::jenkins::{Jenkins, http_client};
use jr_bench_driver::secret::{Credentials, Secret};
use jr_bench_driver::{Outcome, Pace, run, webhook};

const USER: &str = "bench";
const TOKEN: &str = "test-token-not-real";
const CRUMB: &str = "crumb-123";
const SESSION: &str = "JSESSIONID.test=abc";
const WEBHOOK_SECRET: &str = "test-webhook-secret";

#[derive(Default)]
struct Counters {
    builds: AtomicU64,
    rejected: AtomicU64,
    hooks: AtomicU64,
}

fn basic(user: &str, token: &str) -> String {
    // Minimal base64 for the expected header.
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let input = format!("{user}:{token}");
    let bytes = input.as_bytes();
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(T[((n >> (18 - 6 * i)) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    format!("Basic {out}")
}

async fn crumb_issuer(headers: HeaderMap) -> (StatusCode, HeaderMap, String) {
    let mut h = HeaderMap::new();
    if headers.get("authorization").and_then(|v| v.to_str().ok()) != Some(&basic(USER, TOKEN)) {
        return (StatusCode::UNAUTHORIZED, h, String::new());
    }
    h.insert(
        "set-cookie",
        format!("{SESSION}; Path=/; HttpOnly").parse().unwrap(),
    );
    (
        StatusCode::OK,
        h,
        format!(
            r#"{{"_class":"hudson.security.csrf.DefaultCrumbIssuer","crumb":"{CRUMB}","crumbRequestField":"Jenkins-Crumb"}}"#
        ),
    )
}

async fn build(State(c): State<Arc<Counters>>, headers: HeaderMap) -> StatusCode {
    let ok = headers.get("authorization").and_then(|v| v.to_str().ok())
        == Some(&basic(USER, TOKEN))
        && headers.get("jenkins-crumb").and_then(|v| v.to_str().ok()) == Some(CRUMB)
        && headers.get("cookie").and_then(|v| v.to_str().ok()) == Some(SESSION);
    if ok {
        c.builds.fetch_add(1, Ordering::Relaxed);
        StatusCode::CREATED
    } else {
        c.rejected.fetch_add(1, Ordering::Relaxed);
        StatusCode::FORBIDDEN
    }
}

async fn hook(State(c): State<Arc<Counters>>, headers: HeaderMap, body: Bytes) -> StatusCode {
    let expected = webhook::signature(&Secret::new(WEBHOOK_SECRET), &body);
    let got = headers
        .get("x-hub-signature-256")
        .and_then(|v| v.to_str().ok());
    let event = headers.get("x-github-event").and_then(|v| v.to_str().ok());
    if got == Some(expected.as_str()) && event == Some("push") {
        c.hooks.fetch_add(1, Ordering::Relaxed);
        StatusCode::OK
    } else {
        StatusCode::UNAUTHORIZED
    }
}

async fn fake_jenkins() -> (String, Arc<Counters>) {
    let counters = Arc::new(Counters::default());
    let app = Router::new()
        .route("/jenkins/crumbIssuer/api/json", get(crumb_issuer))
        .route("/jenkins/job/folder-0001/job/job-00001/build", post(build))
        .route("/jenkins/api/json", get(|| async { "{}" }))
        .route(
            "/jenkins/broken",
            get(|| async { StatusCode::INTERNAL_SERVER_ERROR }),
        )
        .route("/jenkins/github-webhook/", post(hook))
        .with_state(Arc::clone(&counters));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{addr}/jenkins"), counters)
}

fn pace(rate: f64, ms: u64, concurrency: usize) -> Pace {
    Pace {
        rate,
        duration: Duration::from_millis(ms),
        concurrency,
    }
}

fn creds() -> Credentials {
    Credentials {
        user: USER.into(),
        token: Secret::new(TOKEN),
    }
}

#[tokio::test]
async fn triggers_builds_with_token_and_crumb() {
    let (base, counters) = fake_jenkins().await;
    let client = http_client(Duration::from_secs(5)).unwrap();
    let mut j = Jenkins::new(client, &base, Some(creds()));
    assert!(j.fetch_crumb().await.unwrap());
    let j = Arc::new(j);
    let report = run("builds", pace(40.0, 500, 4), move |_| {
        let j = Arc::clone(&j);
        async move { j.trigger("folder-0001/job-00001").await }
    })
    .await
    .unwrap();
    assert_eq!(report.planned, 20);
    assert_eq!(report.sent + report.skipped_saturated, 20);
    assert_eq!(report.ok, report.sent, "{report:?}");
    assert!(report.errors.is_empty());
    assert_eq!(counters.builds.load(Ordering::Relaxed), report.sent);
    assert_eq!(counters.rejected.load(Ordering::Relaxed), 0);
    assert!(report.latency_ms.p50 > 0.0);
    assert!(report.latency_ms.p50 <= report.latency_ms.p95);
    assert!(report.latency_ms.p95 <= report.latency_ms.p99);
    assert!(report.latency_ms.p99 <= report.latency_ms.max);
    // The token never reaches the report.
    let json = serde_json::to_string(&report).unwrap();
    assert!(!json.contains(TOKEN));
    for key in ["p50", "p95", "p99", "errors", "skipped_saturated"] {
        assert!(json.contains(key), "{key}");
    }
}

#[tokio::test]
async fn wrong_token_fails_the_crumb_request() {
    let (base, _) = fake_jenkins().await;
    let client = http_client(Duration::from_secs(5)).unwrap();
    let bad = Credentials {
        user: USER.into(),
        token: Secret::new("wrong"),
    };
    let mut j = Jenkins::new(client, &base, Some(bad));
    let err = j.fetch_crumb().await.unwrap_err().to_string();
    assert!(err.contains("401"), "{err}");
    assert!(!err.contains("wrong"));
}

#[tokio::test]
async fn http_errors_and_transport_errors_are_counted() {
    let (base, _) = fake_jenkins().await;
    let client = http_client(Duration::from_secs(5)).unwrap();
    let j = Arc::new(Jenkins::new(client, &base, None));
    let report = run("pages", pace(50.0, 200, 4), move |i| {
        let j = Arc::clone(&j);
        async move {
            if i % 2 == 0 {
                j.get("/api/json").await
            } else {
                j.get("/broken").await
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(
        report.ok + report.errors.get("http_500").copied().unwrap_or(0),
        report.sent
    );
    assert!(report.ok > 0);

    // Nothing listens on this port: transport errors, no latency samples.
    let closed = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap()
    };
    let client = http_client(Duration::from_secs(2)).unwrap();
    let j = Arc::new(Jenkins::new(client, &format!("http://{closed}"), None));
    let report = run("pages", pace(20.0, 100, 2), move |_| {
        let j = Arc::clone(&j);
        async move { j.get("/").await }
    })
    .await
    .unwrap();
    assert_eq!(report.ok, 0);
    assert_eq!(report.errors.get("connect").copied(), Some(report.sent));
}

#[tokio::test]
async fn signed_webhooks_are_accepted() {
    let (base, counters) = fake_jenkins().await;
    let client = http_client(Duration::from_secs(5)).unwrap();
    let url = format!("{base}/github-webhook/");
    let shared = Arc::new((client, url));
    let report = run("webhooks", pace(100.0, 300, 8), move |i| {
        let shared = Arc::clone(&shared);
        async move {
            let secret = Secret::new(WEBHOOK_SECRET);
            webhook::send(&shared.0, &shared.1, Some(&secret), i, 10).await
        }
    })
    .await
    .unwrap();
    assert_eq!(report.ok, report.sent, "{report:?}");
    assert_eq!(counters.hooks.load(Ordering::Relaxed), report.sent);

    // A wrong secret is rejected by the receiver.
    let client = http_client(Duration::from_secs(5)).unwrap();
    let bad = Secret::new("other");
    let out = webhook::send(
        &client,
        &format!("{base}/github-webhook/"),
        Some(&bad),
        0,
        1,
    )
    .await;
    assert_eq!(out, Outcome::Status(401));
}
