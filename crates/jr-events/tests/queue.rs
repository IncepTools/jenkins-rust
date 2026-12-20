//! Behaviour of the durable event queue: order, in-flight limit, redelivery, takeover,
//! de-duplication, coalescing, limits, crash recovery and storage failures.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use std::time::Duration;

use common::{A, B, C, Flaky, push};
use jr_events::{EventQueue, EventsError, PushOutcome, QueueOptions, encode_record};
use jr_proto::events::v1 as pb;
use jr_storage::{BlobStore, Key, LocalFsStore, MemoryStore};

fn opts() -> QueueOptions {
    QueueOptions::default()
}

async fn memory(opts: QueueOptions) -> EventQueue<MemoryStore> {
    EventQueue::open(MemoryStore::new(), opts).await.unwrap()
}

/// Waits briefly; `None` means nothing was delivered within the time.
async fn try_next<S: BlobStore>(
    sub: &jr_events::Subscription<S>,
    max: u64,
) -> Option<Option<Result<pb::Event, EventsError>>> {
    tokio::time::timeout(Duration::from_millis(150), sub.next(max))
        .await
        .ok()
}

#[tokio::test]
async fn delivers_in_order_and_ack_removes() {
    let q = memory(opts()).await;
    for i in 1..=3u64 {
        let out = q
            .push(push(&format!("d{i}"), "o/r", "refs/heads/main", A, B))
            .await
            .unwrap();
        assert_eq!(out, PushOutcome::Enqueued(i));
    }
    let st = q.status();
    assert_eq!(st.queued, 3);
    assert!(st.bytes > 0 && st.oldest_received_unix_millis > 0);
    assert!(!st.subscribed);

    let sub = q.subscribe();
    assert!(q.status().subscribed);
    for i in 1..=3u64 {
        let ev = sub.next(10).await.unwrap().unwrap();
        assert_eq!(ev.sequence, i);
        assert_eq!(ev.delivery_attempt, 1);
        assert_eq!(ev.delivery_id, format!("d{i}"));
        assert_eq!(ev.repository, "o/r");
        assert_eq!(ev.head, B);
    }
    assert_eq!(q.status().in_flight, 3);
    assert_eq!(q.ack(&[1, 2, 3]).await.unwrap(), 3);
    let st = q.status();
    assert_eq!((st.queued, st.in_flight, st.bytes), (0, 0, 0));
    assert_eq!(st.oldest_received_unix_millis, 0);
    // Acknowledging again is harmless.
    assert_eq!(q.ack(&[1, 2, 3, 0, 99]).await.unwrap(), 0);
}

#[tokio::test]
async fn in_flight_limit_holds_back_until_ack() {
    let q = memory(opts()).await;
    q.push(push("d1", "o/r", "refs/heads/a", A, B))
        .await
        .unwrap();
    q.push(push("d2", "o/r", "refs/heads/b", A, B))
        .await
        .unwrap();
    let sub = q.subscribe();
    assert_eq!(sub.next(1).await.unwrap().unwrap().sequence, 1);
    assert!(
        try_next(&sub, 1).await.is_none(),
        "second event sent past the limit"
    );
    q.ack(&[1]).await.unwrap();
    assert_eq!(sub.next(1).await.unwrap().unwrap().sequence, 2);
}

#[tokio::test]
async fn waits_for_new_events() {
    let q = memory(opts()).await;
    let sub = q.subscribe();
    assert!(try_next(&sub, 10).await.is_none());
    let q2 = q.clone();
    let pusher = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(50)).await;
        q2.push(push("d1", "o/r", "refs/heads/main", A, B))
            .await
            .unwrap();
    });
    let ev = tokio::time::timeout(Duration::from_secs(5), sub.next(10))
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(ev.sequence, 1);
    pusher.await.unwrap();
}

#[tokio::test]
async fn unacknowledged_events_are_redelivered_to_the_next_subscriber() {
    let q = memory(opts()).await;
    q.push(push("d1", "o/r", "refs/heads/main", A, B))
        .await
        .unwrap();
    let sub = q.subscribe();
    assert_eq!(sub.next(10).await.unwrap().unwrap().delivery_attempt, 1);
    drop(sub);
    let st = q.status();
    assert!(!st.subscribed);
    assert_eq!(st.in_flight, 0);
    let sub = q.subscribe();
    let ev = sub.next(10).await.unwrap().unwrap();
    assert_eq!((ev.sequence, ev.delivery_attempt), (1, 2));
}

#[tokio::test]
async fn a_new_subscriber_takes_over() {
    let q = memory(opts()).await;
    q.push(push("d1", "o/r", "refs/heads/main", A, B))
        .await
        .unwrap();
    let old = q.subscribe();
    assert_eq!(old.next(10).await.unwrap().unwrap().sequence, 1);
    let new = q.subscribe();
    assert!(
        old.next(10).await.is_none(),
        "old subscription still active"
    );
    // The takeover made event 1 deliverable again.
    assert_eq!(new.next(10).await.unwrap().unwrap().delivery_attempt, 2);
    // Dropping the old subscription does not disturb the new one.
    drop(old);
    assert!(q.status().subscribed);
    assert_eq!(q.status().in_flight, 1);
}

#[tokio::test]
async fn repeated_delivery_ids_are_not_queued_twice() {
    let q = memory(opts()).await;
    let first = q.push(push("same", "o/r", "refs/heads/main", A, B)).await;
    assert_eq!(first.unwrap(), PushOutcome::Enqueued(1));
    let again = q.push(push("same", "o/r", "refs/heads/main", A, B)).await;
    assert_eq!(again.unwrap(), PushOutcome::Duplicate);
    // Another provider's id space is separate.
    let mut gitea = push("same", "o/r", "refs/heads/main", A, B);
    gitea.provider = jr_events::Provider::Gitea;
    assert_eq!(q.push(gitea).await.unwrap(), PushOutcome::Enqueued(2));
    // No delivery id: never treated as a duplicate.
    q.push(push("", "o/r", "refs/heads/x", A, B)).await.unwrap();
    q.push(push("", "o/r", "refs/heads/x", A, B)).await.unwrap();
    assert_eq!(q.status().queued, 4);

    let off = memory(QueueOptions {
        dedupe_window: Duration::ZERO,
        ..opts()
    })
    .await;
    off.push(push("same", "o/r", "refs/heads/main", A, B))
        .await
        .unwrap();
    let out = off.push(push("same", "o/r", "refs/heads/main", A, B)).await;
    assert_eq!(out.unwrap(), PushOutcome::Enqueued(2));
}

#[tokio::test]
async fn coalescing_merges_pushes_to_the_same_ref() {
    let q = memory(QueueOptions {
        coalesce_window: Duration::from_secs(60),
        ..opts()
    })
    .await;
    assert_eq!(
        q.push(push("d1", "o/r", "refs/heads/main", A, B))
            .await
            .unwrap(),
        PushOutcome::Enqueued(1)
    );
    assert_eq!(
        q.push(push("d2", "o/r", "refs/heads/dev", A, B))
            .await
            .unwrap(),
        PushOutcome::Enqueued(2)
    );
    assert_eq!(
        q.push(push("d3", "o/r", "refs/heads/main", B, C))
            .await
            .unwrap(),
        PushOutcome::Coalesced(1)
    );
    // A ref creation (zero "before") is never merged.
    let zero = "0000000000000000000000000000000000000000";
    assert_eq!(
        q.push(push("d4", "o/r", "refs/heads/main", zero, C))
            .await
            .unwrap(),
        PushOutcome::Enqueued(3)
    );
    assert_eq!(q.status().queued, 3);

    let sub = q.subscribe();
    let first = sub.next(10).await.unwrap().unwrap();
    assert_eq!(first.sequence, 1);
    assert_eq!(first.head, C, "coalesced event carries the latest head");
    assert_eq!(first.delivery_id, "d3");
    assert_eq!(first.coalesced, 1);
    assert_eq!(
        first.payload,
        common::push_body("o/r", "refs/heads/main", B, C)
    );

    // Event 1 was sent: a later push to main is queued separately, never merged into it.
    let out = q
        .push(push("d5", "o/r", "refs/heads/main", C, A))
        .await
        .unwrap();
    assert_eq!(out, PushOutcome::Enqueued(4));
}

#[tokio::test]
async fn coalescing_is_off_by_default() {
    let q = memory(opts()).await;
    q.push(push("d1", "o/r", "refs/heads/main", A, B))
        .await
        .unwrap();
    let out = q
        .push(push("d2", "o/r", "refs/heads/main", B, C))
        .await
        .unwrap();
    assert_eq!(out, PushOutcome::Enqueued(2));
}

#[tokio::test]
async fn limits_refuse_without_storing() {
    let q = memory(QueueOptions {
        max_events: 2,
        ..opts()
    })
    .await;
    q.push(push("d1", "o/r", "refs/heads/a", A, B))
        .await
        .unwrap();
    q.push(push("d2", "o/r", "refs/heads/b", A, B))
        .await
        .unwrap();
    let err = q
        .push(push("d3", "o/r", "refs/heads/c", A, B))
        .await
        .unwrap_err();
    assert!(
        matches!(err, EventsError::QueueFull { events: 2, .. }),
        "{err}"
    );
    // The refused delivery id was not remembered: a retry after an ack is accepted.
    q.ack(&[1]).await.unwrap();
    let out = q
        .push(push("d3", "o/r", "refs/heads/c", A, B))
        .await
        .unwrap();
    assert_eq!(out, PushOutcome::Enqueued(3));

    let small = memory(QueueOptions {
        max_bytes: 10,
        ..opts()
    })
    .await;
    let err = small.push(push("d1", "o/r", "refs/heads/a", A, B)).await;
    assert!(matches!(err, Err(EventsError::QueueFull { .. })));

    // Merging must also respect the byte limit.
    let one = u64::try_from(common::push_body("o/r", "refs/heads/a", A, B).len()).unwrap();
    let tight = memory(QueueOptions {
        max_bytes: one,
        coalesce_window: Duration::from_secs(60),
        ..opts()
    })
    .await;
    tight
        .push(push("d1", "o/r", "refs/heads/a", A, B))
        .await
        .unwrap();
    let mut bigger = push("d2", "o/r", "refs/heads/a", B, C);
    bigger.payload = vec![b' '; usize::try_from(one).unwrap() + 1].into();
    bigger.normalized.ref_update = true;
    assert!(matches!(
        tight.push(bigger).await,
        Err(EventsError::QueueFull { .. })
    ));
}

#[tokio::test]
async fn queue_survives_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    {
        let q = EventQueue::open(LocalFsStore::open(dir.path()).await.unwrap(), opts())
            .await
            .unwrap();
        q.push(push("d1", "o/r", "refs/heads/a", A, B))
            .await
            .unwrap();
        q.push(push("d2", "o/r", "refs/heads/b", A, B))
            .await
            .unwrap();
        q.push(push("d3", "o/r", "refs/heads/c", A, B))
            .await
            .unwrap();
        let sub = q.subscribe();
        sub.next(10).await.unwrap().unwrap();
        q.ack(&[1]).await.unwrap();
        // Event 2 was sent but not acknowledged when the process "stopped".
        sub.next(10).await.unwrap().unwrap();
    }
    let q = EventQueue::open(LocalFsStore::open(dir.path()).await.unwrap(), opts())
        .await
        .unwrap();
    assert_eq!(q.status().queued, 2);
    let sub = q.subscribe();
    let ev = sub.next(10).await.unwrap().unwrap();
    assert_eq!((ev.sequence, ev.delivery_id.as_str()), (2, "d2"));
    assert_eq!(sub.next(10).await.unwrap().unwrap().sequence, 3);
    // New events continue after the highest stored sequence.
    let out = q
        .push(push("d4", "o/r", "refs/heads/d", A, B))
        .await
        .unwrap();
    assert_eq!(out, PushOutcome::Enqueued(4));
}

#[tokio::test]
async fn recovered_events_are_never_merged_into() {
    let store = MemoryStore::new();
    let o = QueueOptions {
        coalesce_window: Duration::from_secs(60),
        ..opts()
    };
    {
        let q = EventQueue::open(store.clone(), o.clone()).await.unwrap();
        q.push(push("d1", "o/r", "refs/heads/main", A, B))
            .await
            .unwrap();
    }
    let q = EventQueue::open(store, o).await.unwrap();
    let out = q
        .push(push("d2", "o/r", "refs/heads/main", B, C))
        .await
        .unwrap();
    assert_eq!(out, PushOutcome::Enqueued(2));
}

#[tokio::test]
async fn unreadable_records_are_skipped_and_kept() {
    let store = MemoryStore::new();
    let garbage = Key::new("events/q/00000000000000000005").unwrap();
    store
        .put(&garbage, b"\xff\xff".to_vec().into())
        .await
        .unwrap();
    // A record stored under the wrong sequence.
    let wrong = Key::new("events/q/00000000000000000007").unwrap();
    let ev = pb::Event {
        sequence: 6,
        ..pb::Event::default()
    };
    store.put(&wrong, encode_record(&ev)).await.unwrap();
    // A key that is not a queue entry at all.
    let stray = Key::new("events/q/readme").unwrap();
    store.put(&stray, b"x".to_vec().into()).await.unwrap();

    let q = EventQueue::open(store.clone(), opts()).await.unwrap();
    assert_eq!(q.status().queued, 0);
    assert!(
        store.get(&garbage).await.unwrap().is_some(),
        "corrupt record deleted"
    );
    // Sequences continue after the highest key seen, so nothing is overwritten.
    let out = q
        .push(push("d1", "o/r", "refs/heads/a", A, B))
        .await
        .unwrap();
    assert_eq!(out, PushOutcome::Enqueued(8));
}

#[tokio::test]
async fn a_record_that_vanishes_or_rots_is_skipped_on_delivery() {
    let store = MemoryStore::new();
    let q = EventQueue::open(store.clone(), opts()).await.unwrap();
    q.push(push("d1", "o/r", "refs/heads/a", A, B))
        .await
        .unwrap();
    q.push(push("d2", "o/r", "refs/heads/b", A, B))
        .await
        .unwrap();
    q.push(push("d3", "o/r", "refs/heads/c", A, B))
        .await
        .unwrap();
    store
        .delete(&Key::new("events/q/00000000000000000001").unwrap())
        .await
        .unwrap();
    store
        .put(
            &Key::new("events/q/00000000000000000002").unwrap(),
            b"\xff".to_vec().into(),
        )
        .await
        .unwrap();
    let sub = q.subscribe();
    assert_eq!(sub.next(10).await.unwrap().unwrap().sequence, 3);
    assert_eq!(q.status().queued, 1);
}

#[tokio::test]
async fn storage_failures_are_reported_and_leave_no_trace() {
    let store = Flaky::default();
    let q = EventQueue::open(store.clone(), opts()).await.unwrap();
    assert!(q.check().await.is_ok());

    store.set_down(true);
    assert!(q.check().await.is_err());
    let err = q
        .push(push("d1", "o/r", "refs/heads/a", A, B))
        .await
        .unwrap_err();
    assert!(matches!(err, EventsError::Storage(_)), "{err}");
    assert_eq!(q.status().queued, 0);
    store.set_down(false);
    // The failed delivery id was forgotten, so the provider's retry is accepted.
    let out = q
        .push(push("d1", "o/r", "refs/heads/a", A, B))
        .await
        .unwrap();
    assert!(matches!(out, PushOutcome::Enqueued(_)));

    // Reading fails during delivery: an error, and the event is sent again later.
    let sub = q.subscribe();
    store.set_down(true);
    assert!(sub.next(10).await.unwrap().is_err());
    assert_eq!(q.status().in_flight, 0);
    store.set_down(false);
    let ev = sub.next(10).await.unwrap().unwrap();
    assert_eq!(ev.delivery_attempt, 2);

    // Deleting fails on ack: an error, the event leaves the index, and a retried ack
    // deletes the left-over record.
    store.set_down(true);
    assert!(q.ack(&[ev.sequence]).await.is_err());
    assert_eq!(q.status().queued, 0);
    store.set_down(false);
    assert_eq!(q.ack(&[ev.sequence]).await.unwrap(), 0);
    let left = store
        .inner
        .list(&Key::new("events").unwrap())
        .await
        .unwrap();
    assert_eq!(left.len(), 0, "{left:?}");

    // Opening fails while storage is down.
    store.set_down(true);
    assert!(EventQueue::open(store.clone(), opts()).await.is_err());
}

#[tokio::test]
async fn coalescing_survives_a_failed_write() {
    let store = Flaky::default();
    let q = EventQueue::open(
        store.clone(),
        QueueOptions {
            coalesce_window: Duration::from_secs(60),
            ..opts()
        },
    )
    .await
    .unwrap();
    q.push(push("d1", "o/r", "refs/heads/main", A, B))
        .await
        .unwrap();
    store.set_down(true);
    assert!(
        q.push(push("d2", "o/r", "refs/heads/main", B, C))
            .await
            .is_err()
    );
    store.set_down(false);
    // The older event stays queued and is no longer a merge target.
    assert_eq!(q.status().queued, 1);
    let out = q
        .push(push("d3", "o/r", "refs/heads/main", B, C))
        .await
        .unwrap();
    assert_eq!(out, PushOutcome::Enqueued(2));
}

#[tokio::test]
async fn slow_storage_times_out() {
    let store = Flaky::default();
    let q = EventQueue::open(
        store.clone(),
        QueueOptions {
            storage_timeout: Duration::from_millis(50),
            ..opts()
        },
    )
    .await
    .unwrap();
    store.set_slow(true);
    let err = q
        .push(push("d1", "o/r", "refs/heads/a", A, B))
        .await
        .unwrap_err();
    assert!(
        matches!(err, EventsError::Timeout { op: "put", .. }),
        "{err}"
    );
    assert!(matches!(
        q.check().await,
        Err(EventsError::Timeout { op: "get", .. })
    ));
    assert_eq!(q.status().queued, 0);
}

#[tokio::test]
async fn shutdown_ends_subscriptions() {
    let q = memory(opts()).await;
    let sub = q.subscribe();
    let q2 = q.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(50)).await;
        q2.begin_shutdown();
    });
    let end = tokio::time::timeout(Duration::from_secs(5), sub.next(10))
        .await
        .unwrap();
    assert!(end.is_none());
    // A subscription made after shutdown ends at once.
    assert!(q.subscribe().next(10).await.is_none());
}

#[tokio::test]
async fn options_are_exposed_normalised() {
    let q = memory(QueueOptions {
        max_events: 0,
        ..opts()
    })
    .await;
    assert_eq!(q.options().max_events, 1);
    assert!(format!("{q:?}").contains("EventQueue"));
    assert!(format!("{:?}", q.subscribe()).contains("Subscription"));
}

#[tokio::test]
async fn a_push_cancelled_mid_write_never_blocks_the_queue() {
    // The HTTP client of a webhook went away while its record was being written (GitHub gives
    // up after 10 s; storage may take up to `storage_timeout`), so the request future was
    // dropped. The write must still finish, or delivery stops at that event for good.
    let store = Flaky::default();
    let q = EventQueue::open(store.clone(), opts()).await.unwrap();
    store.set_slow(true);
    let dropped = tokio::time::timeout(
        Duration::from_millis(100),
        q.push(push("d1", "o/r", "refs/heads/main", A, B)),
    )
    .await;
    assert!(dropped.is_err(), "the push should still be writing");
    store.set_slow(false);
    assert_eq!(
        q.push(push("d2", "o/r", "refs/heads/dev", A, B))
            .await
            .unwrap(),
        PushOutcome::Enqueued(2)
    );

    let sub = q.subscribe();
    for want in ["d1", "d2"] {
        let ev = tokio::time::timeout(Duration::from_secs(5), sub.next(10))
            .await
            .expect("delivery is stuck behind the cancelled push")
            .unwrap()
            .unwrap();
        assert_eq!(ev.delivery_id, want);
    }
}

#[tokio::test]
async fn kept_headers_count_against_the_byte_limit() {
    let q = memory(QueueOptions {
        max_bytes: 1000,
        ..opts()
    })
    .await;
    let mut ev = push("d1", "o/r", "refs/heads/main", A, B);
    let payload = len(&ev.payload);
    ev.headers = vec![pb::Header {
        name: "x-github-hook-id".into(),
        value: "x".repeat(1000),
    }];
    assert!(payload < 1000);
    assert!(matches!(
        q.push(ev).await,
        Err(EventsError::QueueFull { .. })
    ));
    assert_eq!(q.status().queued, 0);

    let mut ev = push("d2", "o/r", "refs/heads/main", A, B);
    ev.headers = vec![pb::Header {
        name: "x-github-hook-id".into(),
        value: "7".into(),
    }];
    q.push(ev).await.unwrap();
    assert_eq!(q.status().bytes, payload + 17);
}

fn len(b: &[u8]) -> u64 {
    u64::try_from(b.len()).unwrap()
}
