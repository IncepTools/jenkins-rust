//! The gRPC API over a real connection: `Subscribe`, `Ack`, `GetStatus`, takeover, shutdown,
//! health and version.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use std::net::SocketAddr;
use std::time::Duration;

use common::{A, B, Flaky, push};
use jr_common::Readiness;
use jr_events::{EventQueue, EventServiceConfig, EventsService, QueueOptions, ServeOptions};
use jr_proto::common::v1::GetInfoRequest;
use jr_proto::common::v1::info_service_client::InfoServiceClient;
use jr_proto::events::v1 as pb;
use pb::event_service_client::EventServiceClient;
use tokio::sync::watch;
use tonic::Code;
use tonic::transport::Channel;
use tonic_health::pb::HealthCheckRequest;
use tonic_health::pb::health_check_response::ServingStatus;
use tonic_health::pb::health_client::HealthClient;

struct Running {
    addr: SocketAddr,
    queue: EventQueue<Flaky>,
    store: Flaky,
    service: EventsService<Flaky>,
    stop: watch::Sender<bool>,
    server: tokio::task::JoinHandle<Result<(), tonic::transport::Error>>,
}

async fn start(cfg: EventServiceConfig) -> Running {
    let store = Flaky::default();
    let queue = EventQueue::open(store.clone(), QueueOptions::default())
        .await
        .unwrap();
    let service = EventsService::new(queue.clone(), cfg);
    assert!(format!("{service:?}").contains("EventsService"));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (stop, mut stop_rx) = watch::channel(false);
    let server = tokio::spawn(jr_events::serve(
        listener,
        service.clone(),
        ServeOptions::default(),
        async move {
            let _ = stop_rx.wait_for(|s| *s).await;
        },
    ));
    Running {
        addr,
        queue,
        store,
        service,
        stop,
        server,
    }
}

async fn client(addr: SocketAddr) -> EventServiceClient<Channel> {
    EventServiceClient::connect(format!("http://{addr}"))
        .await
        .unwrap()
}

async fn next(stream: &mut tonic::Streaming<pb::Event>) -> Option<pb::Event> {
    tokio::time::timeout(Duration::from_secs(5), stream.message())
        .await
        .expect("no message within 5 s")
        .unwrap()
}

#[tokio::test]
async fn subscribe_ack_and_status() {
    let run = start(EventServiceConfig::default()).await;
    for i in 1..=3 {
        run.queue
            .push(push(
                &format!("d{i}"),
                "o/r",
                &format!("refs/heads/b{i}"),
                A,
                B,
            ))
            .await
            .unwrap();
    }
    let mut c = client(run.addr).await;
    let mut stream = c
        .subscribe(pb::SubscribeRequest { max_in_flight: 2 })
        .await
        .unwrap()
        .into_inner();
    let first = next(&mut stream).await.unwrap();
    let second = next(&mut stream).await.unwrap();
    assert_eq!((first.sequence, second.sequence), (1, 2));
    assert_eq!(first.delivery_attempt, 1);

    let status = c
        .get_status(pb::GetStatusRequest {})
        .await
        .unwrap()
        .into_inner();
    assert_eq!(status.queued, 3);
    assert_eq!(status.in_flight, 2);
    assert!(status.subscribed && status.observe_only);
    assert!(status.queued_bytes > 0 && status.oldest_received_unix_millis > 0);

    // The third event waits for an acknowledgement.
    let early = tokio::time::timeout(Duration::from_millis(150), stream.message()).await;
    assert!(early.is_err(), "third event sent past max_in_flight");
    let acked = c
        .ack(pb::AckRequest {
            sequences: vec![1, 2, 42],
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(acked.removed, 2);
    assert_eq!(next(&mut stream).await.unwrap().sequence, 3);
}

#[tokio::test]
async fn a_new_subscriber_takes_over_and_gets_redeliveries() {
    let run = start(EventServiceConfig::default()).await;
    run.queue
        .push(push("d1", "o/r", "refs/heads/main", A, B))
        .await
        .unwrap();
    let mut c = client(run.addr).await;
    let mut old = c
        .subscribe(pb::SubscribeRequest { max_in_flight: 0 })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(next(&mut old).await.unwrap().delivery_attempt, 1);

    let mut new = c
        .subscribe(pb::SubscribeRequest { max_in_flight: 0 })
        .await
        .unwrap()
        .into_inner();
    // The old stream ends cleanly; the unacknowledged event goes to the new subscriber.
    assert!(next(&mut old).await.is_none());
    let ev = next(&mut new).await.unwrap();
    assert_eq!((ev.sequence, ev.delivery_attempt), (1, 2));

    // A subscriber that goes away releases its events too.
    drop(new);
    let start = std::time::Instant::now();
    while run.queue.status().subscribed {
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "subscription not released"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(run.queue.status().in_flight, 0);
}

#[tokio::test]
async fn too_many_acks_and_storage_errors() {
    let run = start(EventServiceConfig {
        max_ack_sequences: 2,
        ..EventServiceConfig::default()
    })
    .await;
    let mut c = client(run.addr).await;
    let err = c
        .ack(pb::AckRequest {
            sequences: vec![1, 2, 3],
        })
        .await
        .unwrap_err();
    assert_eq!(err.code(), Code::InvalidArgument);

    run.queue
        .push(push("d1", "o/r", "refs/heads/main", A, B))
        .await
        .unwrap();
    // Reading fails: the stream ends with UNAVAILABLE; the event stays queued.
    run.store.set_down(true);
    let mut stream = c
        .subscribe(pb::SubscribeRequest { max_in_flight: 0 })
        .await
        .unwrap()
        .into_inner();
    let err = tokio::time::timeout(Duration::from_secs(5), stream.message())
        .await
        .unwrap()
        .unwrap_err();
    assert_eq!(err.code(), Code::Unavailable);
    let err = c
        .ack(pb::AckRequest { sequences: vec![1] })
        .await
        .unwrap_err();
    assert_eq!(err.code(), Code::Unavailable);
}

#[tokio::test]
async fn shutdown_ends_streams_and_stops_the_server() {
    let run = start(EventServiceConfig::default()).await;
    let mut c = client(run.addr).await;
    let mut stream = c
        .subscribe(pb::SubscribeRequest { max_in_flight: 0 })
        .await
        .unwrap()
        .into_inner();
    run.service.begin_shutdown();
    run.stop.send_replace(true);
    assert!(next(&mut stream).await.is_none());
    tokio::time::timeout(Duration::from_secs(5), run.server)
        .await
        .expect("server did not stop")
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn health_info_and_storage_probe() {
    let run = start(EventServiceConfig::default()).await;
    let channel = Channel::from_shared(format!("http://{}", run.addr))
        .unwrap()
        .connect()
        .await
        .unwrap();
    let mut health = HealthClient::new(channel.clone());
    let resp = health
        .check(HealthCheckRequest {
            service: jr_events::EVENT_SERVICE_NAME.into(),
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(resp.status(), ServingStatus::Serving);

    let info = InfoServiceClient::new(channel)
        .get_info(GetInfoRequest {})
        .await
        .unwrap()
        .into_inner();
    assert_eq!(info.service, "jr-events");
    assert!(info.api_packages.contains(&"jr.events.v1".to_owned()));

    // The probe follows storage, and stops when asked.
    let readiness = Readiness::new();
    let state = jr_events::ServingState::new(readiness.clone()).await;
    let (stop_tx, stop_rx) = watch::channel(false);
    let probe = tokio::spawn(jr_events::run_storage_probe(
        run.queue.clone(),
        state.clone(),
        Duration::from_millis(20),
        stop_rx,
    ));
    wait_until(|| state.is_ready()).await;
    run.store.set_down(true);
    wait_until(|| !state.is_ready()).await;
    run.store.set_down(false);
    wait_until(|| state.is_ready()).await;
    stop_tx.send_replace(true);
    tokio::time::timeout(Duration::from_secs(5), probe)
        .await
        .unwrap()
        .unwrap();
    state.begin_shutdown().await;
    assert!(state.is_stopping() && !readiness.is_ready());
}

async fn wait_until(mut cond: impl FnMut() -> bool) {
    let start = std::time::Instant::now();
    while !cond() {
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "condition not met in 5 s"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Guards the `Ack` round trip behind the serial forwarder at ~32 events/s (2026-12-20
/// stock-versus-migrated comparison, B6). The gRPC port accepted connections with Nagle's
/// algorithm on, because tonic ignores its `tcp_nodelay` option for
/// `serve_with_incoming_shutdown`; with the Java adapter's client every unary answer then waited
/// for a delayed TCP acknowledgement, and `Ack` took 23.7 ms on Linux loopback.
///
/// tonic's own client acknowledges promptly, so this test does **not** fail without the fix: it
/// only keeps the round trip small. What the fix relies on, `TCP_NODELAY` on every accepted
/// connection, is pinned by `accepted_connections_have_nodelay` in `jr_common::grpc`; the stall
/// itself was measured with the Java client (`docs/components/events.md`, Forwarding throughput).
#[tokio::test]
async fn ack_round_trip_stays_small() {
    let r = start(EventServiceConfig::default()).await;
    let mut c = client(r.addr).await;
    // Unknown sequences are ignored, so the call does no storage work: what is timed is the
    // round trip. The first call opens the connection.
    c.get_status(pb::GetStatusRequest {}).await.unwrap();
    let mut times = Vec::new();
    for _ in 0..41 {
        let started = std::time::Instant::now();
        c.ack(pb::AckRequest {
            sequences: vec![1, 2],
        })
        .await
        .unwrap();
        times.push(started.elapsed());
    }
    times.sort();
    let median = times[times.len() / 2];
    assert!(
        median < Duration::from_millis(8),
        "median Ack round trip {median:?}: answers wait for delayed TCP acknowledgements"
    );
    r.stop.send(true).unwrap();
}
