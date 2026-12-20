//! Webhook intake over real HTTP: signature checks, status codes, limits, and what ends up in
//! the queue.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use std::collections::HashMap;
use std::net::SocketAddr;
use std::time::Duration;

use common::{A, B, Flaky, get, post, post_github, push_body};
use jr_events::{
    ConnectionLimits, EventQueue, Mode, Provider, QueueOptions, RateLimiter, Secret, WebhookConfig,
    WebhookListener, WebhookState,
};
use tokio::io::AsyncWriteExt as _;

const SECRET: &[u8] = b"test-webhook-secret";

struct Intake {
    addr: SocketAddr,
    queue: EventQueue<Flaky>,
    store: Flaky,
    state: WebhookState<Flaky>,
}

#[derive(Default)]
struct Setup {
    queue: QueueOptions,
    hook: WebhookConfig,
    rate: u32,
    connections: ConnectionLimits,
}

async fn start(setup: Setup) -> Intake {
    let store = Flaky::default();
    let queue = EventQueue::open(store.clone(), setup.queue).await.unwrap();
    let secrets = HashMap::from([
        (Provider::GitHub, Secret::new(SECRET)),
        (Provider::GitLab, Secret::new(b"gitlab-token")),
        (Provider::Gitea, Secret::new(SECRET)),
    ]);
    let state = WebhookState::new(
        queue.clone(),
        secrets,
        RateLimiter::new(setup.rate, 100),
        setup.hook,
    );
    assert!(format!("{state:?}").contains("github"));
    let app = jr_events::webhook_router(state.clone())
        .merge(jr_events::status_router(queue.clone(), Mode::Observe));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let listener = WebhookListener::new(listener, setup.connections);
    tokio::spawn(async move { axum::serve(listener, app).await });
    Intake {
        addr,
        queue,
        store,
        state,
    }
}

#[tokio::test]
async fn signed_push_is_queued_byte_exact() {
    let intake = start(Setup::default()).await;
    let body = push_body("o/r", "refs/heads/main", A, B);
    let resp = post_github(intake.addr, SECRET, "del-1", &body).await;
    assert_eq!(resp.status, 202, "{resp:?}");

    let sub = intake.queue.subscribe();
    let ev = sub.next(10).await.unwrap().unwrap();
    assert_eq!(ev.payload, body);
    assert_eq!(ev.event_type, "push");
    assert_eq!(ev.delivery_id, "del-1");
    assert_eq!(ev.repository, "o/r");
    assert_eq!(ev.git_ref, "refs/heads/main");
    assert_eq!(ev.head, B);
    assert!(ev.observe_only, "observe mode is the default");
    let names: Vec<&str> = ev.headers.iter().map(|h| h.name.as_str()).collect();
    assert!(names.contains(&"x-hub-signature-256"), "{names:?}");
    assert!(names.contains(&"content-type"));
    assert!(!names.contains(&"content-length") && !names.contains(&"host"));

    // The provider resends the same delivery: answered 200, not queued again.
    let again = post_github(intake.addr, SECRET, "del-1", &body).await;
    assert_eq!(again.status, 200);
    assert_eq!(intake.queue.status().queued, 1);

    let status = get(intake.addr, "/status").await;
    assert_eq!(status.status, 200);
    let json: serde_json::Value = serde_json::from_str(&status.body).unwrap();
    assert_eq!(json["mode"], "observe");
    assert_eq!(json["queued"], 1);
    assert_eq!(json["in_flight"], 1);
    assert_eq!(json["subscribed"], true);
}

#[tokio::test]
async fn bad_or_missing_signatures_are_rejected() {
    let intake = start(Setup::default()).await;
    let body = push_body("o/r", "refs/heads/main", A, B);
    let wrong = post_github(intake.addr, b"another-secret", "d1", &body).await;
    assert_eq!(wrong.status, 401);
    let unsigned = post(
        intake.addr,
        "/webhook/github",
        &[("X-GitHub-Event", "push"), ("X-GitHub-Delivery", "d2")],
        &body,
    )
    .await;
    assert_eq!(unsigned.status, 401);
    let malformed = post(
        intake.addr,
        "/webhook/github",
        &[
            ("X-GitHub-Event", "push"),
            ("X-Hub-Signature-256", "md5=00"),
        ],
        &body,
    )
    .await;
    assert_eq!(malformed.status, 401);
    assert_eq!(intake.queue.status().queued, 0);
}

#[tokio::test]
async fn unknown_providers_and_bad_requests() {
    let intake = start(Setup::default()).await;
    let body = b"{}";
    assert_eq!(
        post(intake.addr, "/webhook/svn", &[], body).await.status,
        404
    );
    // Bitbucket is a known provider, but has no secret configured here.
    let bb = post(
        intake.addr,
        "/webhook/bitbucket",
        &[("X-Event-Key", "repo:push")],
        body,
    )
    .await;
    assert_eq!(bb.status, 404);
    // No event type header.
    let sig = common::github_signature(SECRET, body);
    let no_type = post(
        intake.addr,
        "/webhook/github",
        &[("X-Hub-Signature-256", &sig)],
        body,
    )
    .await;
    assert_eq!(no_type.status, 400);
    // Wrong method.
    assert_eq!(get(intake.addr, "/webhook/github").await.status, 405);
}

#[tokio::test]
async fn gitlab_token_is_checked_and_never_stored() {
    let intake = start(Setup::default()).await;
    let body = serde_json::json!({
        "ref": "refs/heads/main", "before": A, "after": B,
        "project": { "path_with_namespace": "g/p" }
    })
    .to_string();
    let headers = [
        ("X-Gitlab-Event", "Push Hook"),
        ("X-Gitlab-Event-UUID", "u-1"),
        ("X-Gitlab-Token", "gitlab-token"),
    ];
    let resp = post(intake.addr, "/webhook/gitlab", &headers, body.as_bytes()).await;
    assert_eq!(resp.status, 202, "{resp:?}");
    let bad = post(
        intake.addr,
        "/webhook/gitlab",
        &[("X-Gitlab-Event", "Push Hook"), ("X-Gitlab-Token", "nope")],
        body.as_bytes(),
    )
    .await;
    assert_eq!(bad.status, 401);

    let sub = intake.queue.subscribe();
    let ev = sub.next(10).await.unwrap().unwrap();
    assert_eq!(ev.repository, "g/p");
    assert_eq!(ev.delivery_id, "u-1");
    assert!(
        ev.headers.iter().all(|h| h.name != "x-gitlab-token"),
        "the shared token must not be written to the queue"
    );
}

#[tokio::test]
async fn oversized_bodies_are_refused() {
    let intake = start(Setup {
        hook: WebhookConfig {
            max_payload_bytes: 64,
            ..WebhookConfig::default()
        },
        ..Setup::default()
    })
    .await;
    let big = vec![b'x'; 100];
    // Declared too large.
    let resp = post_github(intake.addr, SECRET, "d1", &big).await;
    assert_eq!(resp.status, 413);
    // Not declared (chunked): refused while reading.
    let sig = common::github_signature(SECRET, &big);
    let head = format!(
        "POST /webhook/github HTTP/1.1\r\nHost: localhost\r\nTransfer-Encoding: chunked\r\n\
         X-GitHub-Event: push\r\nX-Hub-Signature-256: {sig}"
    );
    let mut chunked = format!("{:x}\r\n", big.len()).into_bytes();
    chunked.extend_from_slice(&big);
    chunked.extend_from_slice(b"\r\n0\r\n\r\n");
    let resp = common::raw_request(intake.addr, &head, &chunked).await;
    assert_eq!(resp.status, 413, "{resp:?}");
    assert_eq!(intake.queue.status().queued, 0);
}

#[tokio::test]
async fn slow_bodies_time_out_and_busy_intake_answers_503() {
    let intake = start(Setup {
        hook: WebhookConfig {
            read_timeout: Duration::from_millis(300),
            max_concurrent: 1,
            ..WebhookConfig::default()
        },
        ..Setup::default()
    })
    .await;
    // A sender that declares 10 bytes and sends 2 holds the only intake slot.
    let mut slow = tokio::net::TcpStream::connect(intake.addr).await.unwrap();
    slow.write_all(
        b"POST /webhook/github HTTP/1.1\r\nHost: localhost\r\nContent-Length: 10\r\n\
          X-GitHub-Event: push\r\nConnection: close\r\n\r\n{}",
    )
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    let body = push_body("o/r", "refs/heads/main", A, B);
    let busy = post_github(intake.addr, SECRET, "d1", &body).await;
    assert_eq!(busy.status, 503);
    assert_eq!(busy.header("retry-after").as_deref(), Some("30"));

    let mut response = Vec::new();
    tokio::io::AsyncReadExt::read_to_end(&mut slow, &mut response)
        .await
        .unwrap();
    assert_eq!(common::parse(&response).status, 408);
    // The slot is free again.
    let ok = post_github(intake.addr, SECRET, "d1", &body).await;
    assert_eq!(ok.status, 202);
}

#[tokio::test]
async fn rate_limit_per_repository() {
    let intake = start(Setup {
        rate: 1,
        ..Setup::default()
    })
    .await;
    let body = push_body("o/r", "refs/heads/main", A, B);
    assert_eq!(
        post_github(intake.addr, SECRET, "d1", &body).await.status,
        202
    );
    let limited = post_github(intake.addr, SECRET, "d2", &body).await;
    assert_eq!(limited.status, 429);
    let wait: u64 = limited.header("retry-after").unwrap().parse().unwrap();
    assert!((1..=61).contains(&wait), "{wait}");
    // Another repository is not affected.
    let other = push_body("o/other", "refs/heads/main", A, B);
    assert_eq!(
        post_github(intake.addr, SECRET, "d3", &other).await.status,
        202
    );
}

#[tokio::test]
async fn full_queue_and_storage_failures_answer_503() {
    let intake = start(Setup {
        queue: QueueOptions {
            max_events: 1,
            ..QueueOptions::default()
        },
        ..Setup::default()
    })
    .await;
    let body = push_body("o/r", "refs/heads/main", A, B);
    assert_eq!(
        post_github(intake.addr, SECRET, "d1", &body).await.status,
        202
    );
    let full = post_github(intake.addr, SECRET, "d2", &body).await;
    assert_eq!(full.status, 503);
    assert!(full.header("retry-after").is_some());

    intake.queue.ack(&[1]).await.unwrap();
    intake.store.set_down(true);
    let down = post_github(intake.addr, SECRET, "d3", &body).await;
    assert_eq!(down.status, 503);
    intake.store.set_down(false);
    // The delivery that failed is accepted on retry.
    assert_eq!(
        post_github(intake.addr, SECRET, "d3", &body).await.status,
        202
    );
}

#[tokio::test]
async fn deliver_mode_and_shutdown() {
    let intake = start(Setup {
        hook: WebhookConfig {
            mode: Mode::Deliver,
            ..WebhookConfig::default()
        },
        ..Setup::default()
    })
    .await;
    // Gitea: unprefixed signature header.
    let body = push_body("o/r", "refs/heads/main", A, B);
    let sig = common::github_signature(SECRET, &body);
    let resp = post(
        intake.addr,
        "/webhook/gitea",
        &[
            ("X-Gitea-Event", "push"),
            ("X-Gitea-Delivery", "g-1"),
            ("X-Gitea-Signature", sig.trim_start_matches("sha256=")),
        ],
        &body,
    )
    .await;
    assert_eq!(resp.status, 202, "{resp:?}");
    let sub = intake.queue.subscribe();
    let ev = sub.next(10).await.unwrap().unwrap();
    assert!(!ev.observe_only);
    assert_eq!(
        ev.provider,
        i32::from(jr_proto::events::v1::Provider::Gitea)
    );

    intake.state.begin_shutdown();
    let resp = post_github(intake.addr, SECRET, "d9", &body).await;
    assert_eq!(resp.status, 503);
}

/// Golden corpus case `events-native-push`: a signed push reaches the subscriber with the
/// normalised fields Native mode builds the Jenkins SCM event from (repository, ref, head,
/// kind of ref change, repository URLs), and with the original payload and signature, so the
/// adapter can still forward it when no SCM event factory takes it.
#[tokio::test]
async fn events_native_push_fields_reach_the_subscriber() {
    use jr_proto::events::v1::RefChange;

    let intake = start(Setup::default()).await;
    let with_urls = |before: &str, after: &str| {
        serde_json::json!({
            "ref": "refs/heads/feature",
            "before": before,
            "after": after,
            "repository": {
                "full_name": "o/r",
                "html_url": "https://scm.example.invalid/o/r",
                "clone_url": "https://scm.example.invalid/o/r.git",
                "ssh_url": "git@scm.example.invalid:o/r.git"
            }
        })
        .to_string()
        .into_bytes()
    };
    let zero = "0".repeat(40);
    let bodies = [with_urls(&zero, B), with_urls(A, B), with_urls(B, &zero)];
    for (i, body) in bodies.iter().enumerate() {
        let resp = post_github(intake.addr, SECRET, &format!("n-{i}"), body).await;
        assert_eq!(resp.status, 202, "{resp:?}");
    }

    let sub = intake.queue.subscribe();
    let mut seen = Vec::new();
    for body in &bodies {
        let ev = sub.next(10).await.unwrap().unwrap();
        assert_eq!(&ev.payload, body, "payload byte for byte");
        assert_eq!(ev.repository, "o/r");
        assert_eq!(ev.git_ref, "refs/heads/feature");
        assert_eq!(
            ev.repository_urls,
            [
                "https://scm.example.invalid/o/r",
                "https://scm.example.invalid/o/r.git",
                "git@scm.example.invalid:o/r.git"
            ]
        );
        assert!(
            ev.headers.iter().any(|h| h.name == "x-hub-signature-256"),
            "the signature is kept for the forward fallback"
        );
        seen.push(ev.ref_change());
    }
    assert_eq!(
        seen,
        [RefChange::Created, RefChange::Updated, RefChange::Deleted]
    );
}

#[tokio::test]
async fn a_sender_that_hangs_up_mid_write_never_blocks_delivery() {
    // GitHub stops waiting after 10 s; a slow store can take longer. Hyper then drops the
    // request; the event must still be stored completely, or delivery stops behind it.
    let intake = start(Setup::default()).await;
    intake.store.set_slow(true);
    let body = push_body("o/r", "refs/heads/main", A, B);
    let sig = common::github_signature(SECRET, &body);
    let mut gone = tokio::net::TcpStream::connect(intake.addr).await.unwrap();
    gone.write_all(
        format!(
            "POST /webhook/github HTTP/1.1\r\nHost: localhost\r\nContent-Length: {}\r\n\
             X-GitHub-Event: push\r\nX-GitHub-Delivery: d1\r\nX-Hub-Signature-256: {sig}\r\n\r\n",
            body.len()
        )
        .as_bytes(),
    )
    .await
    .unwrap();
    gone.write_all(&body).await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    drop(gone);
    tokio::time::sleep(Duration::from_millis(100)).await;
    intake.store.set_slow(false);

    let resp = post_github(intake.addr, SECRET, "d2", &body).await;
    assert_eq!(resp.status, 202, "{resp:?}");
    let sub = intake.queue.subscribe();
    for want in ["d1", "d2"] {
        let ev = tokio::time::timeout(Duration::from_secs(5), sub.next(10))
            .await
            .expect("delivery is stuck behind the dropped webhook")
            .unwrap()
            .unwrap();
        assert_eq!(ev.delivery_id, want);
    }
}

#[tokio::test]
async fn a_forwarded_webhook_coming_back_is_refused_as_a_loop() {
    // With the plugin's path routed to jr-events, the adapter's forward of d1 comes back
    // here. Accepted, it would be answered 200 "duplicate", and the adapter would acknowledge
    // a webhook that never reached the plugin.
    let intake = start(Setup::default()).await;
    let body = push_body("o/r", "refs/heads/main", A, B);
    assert_eq!(
        post_github(intake.addr, SECRET, "d1", &body).await.status,
        202
    );
    let sig = common::github_signature(SECRET, &body);
    let resp = post(
        intake.addr,
        "/webhook/github",
        &[
            ("X-GitHub-Event", "push"),
            ("X-GitHub-Delivery", "d1"),
            ("X-Hub-Signature-256", &sig),
            ("X-Jr-Events-Forwarded", "1/1"),
        ],
        &body,
    )
    .await;
    assert_eq!(resp.status, 421, "{resp:?}");
    assert!(resp.body.contains("forwarding loop"), "{resp:?}");
    assert_eq!(intake.queue.status().queued, 1);
}

#[tokio::test]
async fn oversized_kept_headers_are_refused() {
    // Headers are not signed: a replayed delivery could carry large copies of the kept ones,
    // making a record larger than the gRPC message limit (it would block delivery) and
    // filling the disk beyond `max_queued_bytes`.
    let intake = start(Setup::default()).await;
    let body = push_body("o/r", "refs/heads/main", A, B);
    let sig = common::github_signature(SECRET, &body);
    let big = "x".repeat(jr_events::MAX_KEPT_HEADER_BYTES);
    let resp = post(
        intake.addr,
        "/webhook/github",
        &[
            ("X-GitHub-Event", "push"),
            ("X-GitHub-Delivery", "d1"),
            ("X-Hub-Signature-256", &sig),
            ("X-GitHub-Hook-ID", &big),
        ],
        &body,
    )
    .await;
    assert_eq!(resp.status, 431, "{resp:?}");
    assert_eq!(intake.queue.status().queued, 0);
    // Headers that are not kept do not count.
    let resp = post(
        intake.addr,
        "/webhook/github",
        &[
            ("X-GitHub-Event", "push"),
            ("X-GitHub-Delivery", "d1"),
            ("X-Hub-Signature-256", &sig),
            ("X-Other", &big),
        ],
        &body,
    )
    .await;
    assert_eq!(resp.status, 202, "{resp:?}");
}

#[tokio::test]
async fn a_connection_that_never_finishes_its_request_is_closed() {
    // Slow-loris: half a request line, then nothing. Without a limit the connection (and a
    // file descriptor) stays open for ever.
    let intake = start(Setup {
        connections: ConnectionLimits {
            max_read_time: Duration::from_millis(300),
            ..ConnectionLimits::default()
        },
        ..Setup::default()
    })
    .await;
    let mut slow = tokio::net::TcpStream::connect(intake.addr).await.unwrap();
    slow.write_all(b"POST /webhook/github HTTP/1.1\r\nHost: loc")
        .await
        .unwrap();
    let mut rest = Vec::new();
    let closed = tokio::time::timeout(
        Duration::from_secs(5),
        tokio::io::AsyncReadExt::read_to_end(&mut slow, &mut rest),
    )
    .await;
    assert!(closed.is_ok(), "the connection was never closed");
    // A webhook sent in time is unaffected.
    let body = push_body("o/r", "refs/heads/main", A, B);
    assert_eq!(
        post_github(intake.addr, SECRET, "d1", &body).await.status,
        202
    );
}

#[tokio::test]
async fn connections_beyond_the_limit_wait_for_a_free_one() {
    let intake = start(Setup {
        connections: ConnectionLimits {
            max_connections: 1,
            ..ConnectionLimits::default()
        },
        ..Setup::default()
    })
    .await;
    let idle = tokio::net::TcpStream::connect(intake.addr).await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    let body = push_body("o/r", "refs/heads/main", A, B);
    let addr = intake.addr;
    let waiting = tokio::spawn(async move { post_github(addr, SECRET, "d1", &body).await });
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!waiting.is_finished(), "a second connection was served");
    drop(idle);
    let resp = tokio::time::timeout(Duration::from_secs(5), waiting)
        .await
        .expect("the waiting connection was never served")
        .unwrap();
    assert_eq!(resp.status, 202);
}
