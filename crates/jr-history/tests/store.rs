//! Behaviour of [`HistoryStore`]: writes and their ordering rules, reads, paging, the bounded
//! scan, the cross-job search, and crash safety (a write that stops half-way never hides a
//! build, never brings a deleted build back, and never leaves the index unreadable).

// Test failures report by panicking.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use common::{FailingStore, build, filter_all, numbers, open, open_with};
use jr_history::{BuildFilter, HistoryError, JobName, SearchKey, StoreOptions};
use jr_proto::history::v1 as pb;
use jr_storage::MemoryStore;

const JOB: &str = "team/app";

#[tokio::test]
async fn put_then_get_returns_the_summary_byte_for_byte() {
    let store = open(MemoryStore::new());
    let mut b = build(JOB, 7, 1000);
    b.description = Some("Ünïcode <b>desc</b>\n".into());
    b.description_folded = "ünïcode <b>desc</b>\n".into();
    b.search_values.push(pb::SearchValue {
        text: "v".into(),
        folded: String::new(),
        exact: false,
    });
    assert!(store.put_build(b.clone()).await.unwrap());
    assert_eq!(store.get_build(JOB, 7).await.unwrap(), Some(b));
    assert_eq!(store.get_build(JOB, 8).await.unwrap(), None);
    assert_eq!(store.get_build("other", 7).await.unwrap(), None);
}

#[tokio::test]
async fn data_survives_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let backend = jr_storage::LocalFsStore::open(dir.path()).await.unwrap();
    let store = open(backend);
    for n in 1..=300 {
        store.put_build(build(JOB, n, i64::from(n))).await.unwrap();
    }
    store.set_indexed(JOB, true).await.unwrap();
    drop(store);
    let backend = jr_storage::LocalFsStore::open(dir.path()).await.unwrap();
    let store = open(backend);
    let state = store.job_state(JOB).await.unwrap();
    assert!(state.exists && state.indexed);
    assert_eq!(state.build_count, 300);
    assert_eq!((state.oldest_number, state.newest_number), (1, 300));
    assert_eq!(
        store.get_build(JOB, 129).await.unwrap().unwrap().number,
        129
    );
}

/// A late "started" event must not turn a finished build back into a running one.
#[tokio::test]
async fn a_finished_build_never_goes_back_to_building() {
    let store = open(MemoryStore::new());
    let mut done = build(JOB, 1, 10);
    done.result = "SUCCESS".into();
    store.put_build(done.clone()).await.unwrap();
    let mut started = build(JOB, 1, 10);
    started.building = true;
    started.result.clear();
    assert!(!store.put_build(started).await.unwrap());
    assert_eq!(store.get_build(JOB, 1).await.unwrap(), Some(done));
}

#[tokio::test]
async fn an_older_revision_is_ignored_and_zero_means_unordered() {
    let store = open(MemoryStore::new());
    let mut v2 = build(JOB, 1, 10);
    v2.revision = 2;
    v2.description = Some("two".into());
    store.put_build(v2.clone()).await.unwrap();
    let mut v1 = v2.clone();
    v1.revision = 1;
    v1.description = Some("one".into());
    assert!(!store.put_build(v1).await.unwrap());
    assert_eq!(store.get_build(JOB, 1).await.unwrap(), Some(v2.clone()));
    let mut unordered = v2.clone();
    unordered.revision = 0;
    unordered.description = Some("zero".into());
    assert!(store.put_build(unordered.clone()).await.unwrap());
    assert_eq!(store.get_build(JOB, 1).await.unwrap(), Some(unordered));
}

#[tokio::test]
async fn invalid_summaries_are_refused() {
    let store = open_with(
        MemoryStore::new(),
        StoreOptions {
            max_summary_bytes: 200,
            ..StoreOptions::default()
        },
    );
    for (b, what) in [
        (build("", 1, 1), "empty job"),
        (build(JOB, 0, 1), "number 0"),
        (build(JOB, -3, 1), "negative number"),
        (
            pb::BuildSummary {
                result: "GREEN".into(),
                ..build(JOB, 1, 1)
            },
            "unknown result",
        ),
    ] {
        assert!(
            matches!(store.put_build(b).await, Err(HistoryError::Invalid(_))),
            "{what}"
        );
    }
    let mut big = build(JOB, 1, 1);
    big.description = Some("x".repeat(300));
    assert!(matches!(
        store.put_build(big).await,
        Err(HistoryError::TooLarge { .. })
    ));
}

/// Regression guard in the spirit of jr-logd's `delete_removes_only_that_build`.
#[tokio::test]
async fn delete_removes_only_that_build() {
    let store = open(MemoryStore::new());
    for n in [1, 10, 100, 128, 129] {
        store.put_build(build(JOB, n, 1)).await.unwrap();
    }
    store.delete_build(JOB, 1).await.unwrap();
    store.delete_build(JOB, 129).await.unwrap();
    store.delete_build(JOB, 5).await.unwrap(); // missing: not an error
    store.delete_build("nope", 5).await.unwrap();
    let page = store
        .list_builds(JOB, &filter_all(), 0, 100, 1000, false)
        .await
        .unwrap();
    assert_eq!(numbers(&page.builds), [128, 100, 10]);
    let state = store.job_state(JOB).await.unwrap();
    assert_eq!(state.build_count, 3);
    assert_eq!(state.newest_number, 128);
}

#[tokio::test]
async fn deleting_a_job_removes_everything_and_nothing_else() {
    let store = open(MemoryStore::new());
    for n in 1..=200 {
        store.put_build(build(JOB, n, 1)).await.unwrap();
        store.put_build(build("team/app2", n, 1)).await.unwrap();
    }
    store.delete_job(JOB).await.unwrap();
    assert!(!store.job_state(JOB).await.unwrap().exists);
    assert_eq!(store.get_build(JOB, 5).await.unwrap(), None);
    assert_eq!(store.job_state("team/app2").await.unwrap().build_count, 200);
    // A new job with the same name starts empty.
    store.put_build(build(JOB, 3, 1)).await.unwrap();
    let page = store
        .list_builds(JOB, &filter_all(), 0, 100, 1000, false)
        .await
        .unwrap();
    assert_eq!(numbers(&page.builds), [3]);
}

#[tokio::test]
async fn rename_moves_builds_and_refuses_an_occupied_target() {
    let store = open(MemoryStore::new());
    for n in 1..=130 {
        store.put_build(build("old", n, 1)).await.unwrap();
    }
    store.set_indexed("old", true).await.unwrap();
    store.put_build(build("taken", 1, 1)).await.unwrap();
    assert!(matches!(
        store.rename_job("old", "taken").await,
        Err(HistoryError::Conflict(_))
    ));
    store.rename_job("old", "folder/new").await.unwrap();
    assert!(!store.job_state("old").await.unwrap().exists);
    let state = store.job_state("folder/new").await.unwrap();
    assert!(state.indexed);
    assert_eq!(state.build_count, 130);
    let b = store.get_build("folder/new", 130).await.unwrap().unwrap();
    assert_eq!(b.job, "folder/new");
    // Renaming a missing job, or onto itself, is a no-op.
    store.rename_job("missing", "x").await.unwrap();
    store.rename_job("folder/new", "folder/new").await.unwrap();
}

#[tokio::test]
async fn set_indexed_creates_and_clears() {
    let store = open(MemoryStore::new());
    store.set_indexed(JOB, true).await.unwrap();
    let s = store.job_state(JOB).await.unwrap();
    assert!(s.exists && s.indexed);
    assert_eq!(s.build_count, 0);
    store.set_indexed(JOB, false).await.unwrap();
    assert!(!store.job_state(JOB).await.unwrap().indexed);
    let page = store
        .list_builds(JOB, &filter_all(), 0, 10, 10, false)
        .await
        .unwrap();
    assert!(!page.indexed && page.builds.is_empty() && page.next_older_than == 0);
}

#[tokio::test]
async fn list_pages_cover_every_build_once_in_number_order() {
    let store = open(MemoryStore::new());
    for n in (1..=500).rev() {
        store.put_build(build(JOB, n, i64::from(n))).await.unwrap();
    }
    let mut seen = Vec::new();
    let mut older_than = 0;
    loop {
        let page = store
            .list_builds(JOB, &filter_all(), older_than, 30, 1000, false)
            .await
            .unwrap();
        assert!(page.builds.len() <= 30);
        seen.extend(numbers(&page.builds));
        if page.next_older_than == 0 {
            break;
        }
        older_than = page.next_older_than;
    }
    assert_eq!(seen, (1..=500).rev().collect::<Vec<_>>());
}

/// A rare match far back must not make one call scan everything: the call stops at the
/// budget, says where to continue, and the caller gets the exact answer over several calls.
#[tokio::test]
async fn list_scan_is_bounded_and_resumable() {
    let store = open(MemoryStore::new());
    for n in 1..=1000 {
        let mut b = build(JOB, n, i64::from(n));
        if n == 3 {
            b.description = Some("needle".into());
        }
        store.put_build(b).await.unwrap();
    }
    let needle = BuildFilter::parse(Some(&pb::BuildFilter {
        search: Some("needle".into()),
        ..pb::BuildFilter::default()
    }))
    .unwrap();
    let first = store
        .list_builds(JOB, &needle, 0, 30, 100, false)
        .await
        .unwrap();
    assert_eq!(first.builds.len(), 0);
    assert_eq!(
        first.next_older_than, 901,
        "continue below the last build looked at"
    );
    let mut older_than = first.next_older_than;
    let mut found = Vec::new();
    let mut calls = 1;
    while older_than != 0 {
        let page = store
            .list_builds(JOB, &needle, older_than, 30, 100, false)
            .await
            .unwrap();
        found.extend(numbers(&page.builds));
        older_than = page.next_older_than;
        calls += 1;
        assert!(calls < 20);
    }
    assert_eq!(found, [3]);
}

#[tokio::test]
async fn list_skips_chunks_outside_the_time_range() {
    let store = open(MemoryStore::new());
    for n in 1..=1000 {
        store
            .put_build(build(JOB, n, i64::from(n) * 10))
            .await
            .unwrap();
    }
    let range = BuildFilter::parse(Some(&pb::BuildFilter {
        since_millis: 50,
        until_millis: 80,
        ..pb::BuildFilter::default()
    }))
    .unwrap();
    // Scan budget of 128 is one chunk: enough only because the others are skipped unread.
    let page = store
        .list_builds(JOB, &range, 0, 30, 200, false)
        .await
        .unwrap();
    assert_eq!(numbers(&page.builds), [7, 6, 5]);
    assert_eq!(page.next_older_than, 0);
}

#[tokio::test]
async fn summaries_only_drops_text_fields() {
    let store = open(MemoryStore::new());
    let mut b = build(JOB, 1, 1);
    b.description = Some("d".into());
    b.display_name_folded = "x".into();
    b.search_values.push(pb::SearchValue::default());
    store.put_build(b.clone()).await.unwrap();
    let page = store
        .list_builds(JOB, &filter_all(), 0, 10, 10, true)
        .await
        .unwrap();
    let got = &page.builds[0];
    assert_eq!(got.description, None);
    assert!(got.search_values.is_empty() && got.display_name_folded.is_empty());
    assert_eq!(got.display_name, b.display_name);
    assert_eq!(got.duration_millis, b.duration_millis);
}

fn jobs(names: &[&str]) -> Vec<JobName> {
    names.iter().map(|n| JobName::parse(n).unwrap()).collect()
}

/// The service never returns a build of a job the request did not name, even when the
/// filter would match it (AGENTS.md rule 3: the adapter names only readable jobs).
#[tokio::test]
async fn search_returns_only_named_jobs() {
    let store = open(MemoryStore::new());
    for job in ["public", "secret", "public2"] {
        for n in 1..=5 {
            store.put_build(build(job, n, i64::from(n))).await.unwrap();
        }
    }
    let page = store
        .search_builds(
            &jobs(&["public", "public2"]),
            &filter_all(),
            None,
            100,
            1000,
            false,
        )
        .await
        .unwrap();
    assert_eq!(page.builds.len(), 10);
    assert!(page.builds.iter().all(|b| b.job != "secret"));
    // "secre" is a prefix of a real job: names are exact, never prefixes.
    let page = store
        .search_builds(&jobs(&["secre"]), &filter_all(), None, 100, 1000, false)
        .await
        .unwrap();
    assert_eq!(page.builds.len(), 0);
    assert_eq!(page.not_indexed, ["secre"]);
}

#[tokio::test]
async fn search_orders_by_time_then_job_then_number_and_pages_exactly() {
    let store = open(MemoryStore::new());
    // Equal timestamps across jobs and within a job exercise every tie-breaker.
    for job in ["b", "a", "c"] {
        for n in 1..=40 {
            store
                .put_build(build(job, n, i64::from(n / 3)))
                .await
                .unwrap();
        }
    }
    let all = jobs(&["c", "a", "b"]);
    let mut expected: Vec<SearchKey> = Vec::new();
    for job in ["a", "b", "c"] {
        for n in 1..=40 {
            expected.push(SearchKey {
                timestamp_millis: i64::from(n / 3),
                job: job.into(),
                number: n,
            });
        }
    }
    expected.sort();
    let mut got = Vec::new();
    let mut after = None;
    loop {
        let page = store
            .search_builds(&all, &filter_all(), after.as_ref(), 7, 10_000, false)
            .await
            .unwrap();
        assert!(!page.too_broad);
        got.extend(page.builds.iter().map(|b| SearchKey {
            timestamp_millis: b.timestamp_millis,
            job: b.job.clone(),
            number: b.number,
        }));
        match page.next {
            Some(k) => after = Some(k),
            None => break,
        }
    }
    assert_eq!(got, expected);
}

#[tokio::test]
async fn search_refuses_rather_than_answer_from_part_of_the_data() {
    let store = open(MemoryStore::new());
    for job in ["a", "b"] {
        for n in 1..=200 {
            store.put_build(build(job, n, i64::from(n))).await.unwrap();
        }
    }
    // Newest-first pruning answers "the latest 10" from the newest chunks alone.
    let page = store
        .search_builds(&jobs(&["a", "b"]), &filter_all(), None, 10, 300, false)
        .await
        .unwrap();
    assert!(!page.too_broad);
    assert_eq!(
        numbers(&page.builds),
        [200, 200, 199, 199, 198, 198, 197, 197, 196, 196]
    );
    // A search that matches nothing has to look at all 400 builds: refused.
    let rare = BuildFilter::parse(Some(&pb::BuildFilter {
        search: Some("needle".into()),
        ..pb::BuildFilter::default()
    }))
    .unwrap();
    let page = store
        .search_builds(&jobs(&["a", "b"]), &rare, None, 10, 300, false)
        .await
        .unwrap();
    assert!(page.too_broad);
    assert!(page.builds.is_empty() && page.next.is_none());
    // A time range lets the chunk bounds skip most of the data.
    let recent = BuildFilter::parse(Some(&pb::BuildFilter {
        since_millis: 190,
        ..pb::BuildFilter::default()
    }))
    .unwrap();
    let page = store
        .search_builds(&jobs(&["a", "b"]), &recent, None, 100, 300, false)
        .await
        .unwrap();
    assert!(!page.too_broad);
    assert_eq!(page.builds.len(), 22);
}

#[tokio::test]
async fn search_reports_jobs_that_are_not_indexed() {
    let store = open(MemoryStore::new());
    store.put_build(build("a", 1, 1)).await.unwrap();
    store.put_build(build("b", 1, 1)).await.unwrap();
    store.set_indexed("b", true).await.unwrap();
    let page = store
        .search_builds(&jobs(&["a", "b", "z"]), &filter_all(), None, 10, 100, false)
        .await
        .unwrap();
    assert_eq!(page.not_indexed, ["a", "z"]);
    assert_eq!(page.builds.len(), 2);
}

// ---- crash safety ----

/// Runs `op` against a store whose `fail_at`-th write fails, for every `fail_at` until the
/// operation succeeds, then checks the index as a fresh process (no cache) would see it.
async fn for_each_failure_point<F, Fut>(
    setup: &[pb::BuildSummary],
    op: F,
    check: impl Fn(Vec<i32>, bool),
) where
    F: Fn(jr_history::HistoryStore<FailingStore>) -> Fut,
    Fut: std::future::Future<Output = Result<(), HistoryError>>,
{
    for fail_at in 0..20 {
        let backend = FailingStore::new();
        let store = open(backend.clone());
        for b in setup {
            store.put_build(b.clone()).await.unwrap();
        }
        backend.fail_write_after(fail_at);
        let ok = op(store).await.is_ok();
        backend.heal();
        let fresh = open(backend.clone());
        let page = fresh
            .list_builds(JOB, &filter_all(), 0, 1000, 100_000, false)
            .await
            .unwrap();
        check(numbers(&page.builds), ok);
        // Whatever happened, the index keeps working: a retry-style write succeeds.
        fresh.put_build(build(JOB, 999, 1)).await.unwrap();
        if ok {
            return;
        }
    }
    panic!("operation never succeeded");
}

#[tokio::test]
async fn a_failed_put_never_hides_other_builds() {
    let setup: Vec<_> = (1..=130).map(|n| build(JOB, n, i64::from(n))).collect();
    let all: Vec<i32> = (1..=130).rev().collect();
    // New build in a new chunk, and a replacement that moves a timestamp outside the bounds.
    for b in [
        build(JOB, 300, 300),
        build(JOB, 5, 1_000_000),
        build(JOB, 5, -7),
    ] {
        let n = b.number;
        let all = all.clone();
        for_each_failure_point(
            &setup,
            |store| {
                let b = b.clone();
                async move { store.put_build(b).await.map(drop) }
            },
            move |got, ok| {
                let without: Vec<i32> = got.iter().copied().filter(|x| *x != n).collect();
                let expected: Vec<i32> = all.iter().copied().filter(|x| *x != n).collect();
                assert_eq!(without, expected, "other builds unchanged");
                if ok {
                    assert!(got.contains(&n));
                }
            },
        )
        .await;
    }
}

/// The time-bound invariant: after any failure, a time-range read still finds the build at
/// whichever timestamp storage holds for it.
#[tokio::test]
async fn a_failed_timestamp_change_never_hides_the_build_from_time_ranges() {
    for fail_at in 0..10 {
        let backend = FailingStore::new();
        let store = open(backend.clone());
        for n in 1..=10 {
            store.put_build(build(JOB, n, 100)).await.unwrap();
        }
        backend.fail_write_after(fail_at);
        let _ = store.put_build(build(JOB, 5, 5000)).await;
        backend.heal();
        let fresh = open(backend.clone());
        let stored_ts = fresh
            .get_build(JOB, 5)
            .await
            .unwrap()
            .unwrap()
            .timestamp_millis;
        let range = BuildFilter::parse(Some(&pb::BuildFilter {
            since_millis: stored_ts,
            until_millis: stored_ts + 1,
            ..pb::BuildFilter::default()
        }))
        .unwrap();
        let page = fresh
            .list_builds(JOB, &range, 0, 100, 1000, false)
            .await
            .unwrap();
        assert!(numbers(&page.builds).contains(&5), "fail_at {fail_at}");
        let hit = fresh
            .search_builds(
                &[JobName::parse(JOB).unwrap()],
                &range,
                None,
                100,
                1000,
                false,
            )
            .await
            .unwrap();
        assert!(numbers(&hit.builds).contains(&5), "fail_at {fail_at}");
    }
}

/// A chunk left behind by an interrupted delete must never bring its builds back.
#[tokio::test]
async fn deleted_builds_never_come_back_after_a_failed_delete() {
    let setup: Vec<_> = (1..=3).map(|n| build(JOB, n, 1)).collect();
    for_each_failure_point(
        &setup,
        |store| async move {
            store.delete_build(JOB, 1).await?;
            store.delete_build(JOB, 2).await?;
            store.delete_build(JOB, 3).await
        },
        |got, ok| {
            if ok {
                assert_eq!(got.len(), 0, "{got:?}");
            }
        },
    )
    .await;
    for fail_at in 0..6 {
        let backend = FailingStore::new();
        let store = open(backend.clone());
        store.put_build(build(JOB, 1, 1)).await.unwrap();
        backend.fail_write_after(fail_at);
        let _ = store.delete_job(JOB).await;
        backend.heal();
        // Re-creating the job, even in the same chunk, must start from empty.
        let fresh = open(backend.clone());
        if fresh.get_build(JOB, 1).await.unwrap().is_none() {
            fresh.put_build(build(JOB, 2, 1)).await.unwrap();
            let page = fresh
                .list_builds(JOB, &filter_all(), 0, 10, 100, false)
                .await
                .unwrap();
            assert_eq!(numbers(&page.builds), [2], "fail_at {fail_at}");
        }
    }
}

#[tokio::test]
async fn an_interrupted_rename_can_be_retried() {
    for fail_at in 0..10 {
        let backend = FailingStore::new();
        let store = open(backend.clone());
        for n in 1..=200 {
            store.put_build(build("old", n, 1)).await.unwrap();
        }
        backend.fail_write_after(fail_at);
        let first = store.rename_job("old", "new").await;
        backend.heal();
        let fresh = open(backend.clone());
        if first.is_err() {
            // Whether nothing moved yet or the copy is complete, a retry finishes the rename.
            fresh.rename_job("old", "new").await.unwrap();
        }
        assert_eq!(
            fresh.job_state("new").await.unwrap().build_count,
            200,
            "fail_at {fail_at}"
        );
        assert!(!fresh.job_state("old").await.unwrap().exists);
    }
}

#[tokio::test]
async fn corrupt_records_are_reported_not_guessed_at() {
    let backend = MemoryStore::new();
    let store = open(backend.clone());
    store.put_build(build(JOB, 1, 1)).await.unwrap();
    let job = JobName::parse(JOB).unwrap();
    let digest = job.digest_hex();
    let key = jr_storage::Key::new(format!("hist/v1/{}/{digest}/head", &digest[..2])).unwrap();
    jr_storage::BlobStore::put(&backend, &key, bytes::Bytes::from_static(b"\x08\x07"))
        .await
        .unwrap();
    let fresh = open(backend);
    assert!(matches!(
        fresh.job_state(JOB).await,
        Err(HistoryError::UnsupportedFormat { version: 7, .. })
    ));
}

#[tokio::test]
async fn storage_timeouts_are_errors_not_hangs() {
    let backend = FailingStore::new();
    backend.hang();
    let store = open_with(
        backend,
        StoreOptions {
            storage_timeout: std::time::Duration::from_millis(50),
            ..StoreOptions::default()
        },
    );
    assert!(matches!(
        store.get_build(JOB, 1).await,
        Err(HistoryError::Timeout { .. })
    ));
    assert!(store.check().await.is_err());
}
