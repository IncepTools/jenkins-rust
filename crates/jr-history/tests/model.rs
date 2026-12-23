//! Property test: any sequence of writes leaves the index answering every read exactly like a
//! simple in-memory model (a map from job and number to summary), rule R1.
//!
//! The match predicate itself ([`BuildFilter::matches`]) is shared with the model: its
//! agreement with Jenkins' `HistoryPageFilter` is pinned by the unit tests in `model.rs`. What
//! this test checks is everything around it: storage layout, chunk bounds, the cache (kept
//! tiny so it evicts constantly), paging cursors, the scan budget and the cross-job order.

// Test failures report by panicking.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use std::collections::{BTreeMap, BTreeSet};

use common::numbers;
use jr_history::{BuildFilter, HistoryStore, JobName, SearchKey, StoreOptions};
use jr_proto::history::v1 as pb;
use jr_storage::MemoryStore;
use proptest::prelude::*;

const JOBS: [&str; 4] = ["a", "b", "folder/c", "ü d"];

#[derive(Debug, Clone)]
enum Op {
    Put {
        job: usize,
        number: i32,
        ts: i64,
        building: bool,
        result: usize,
        word: usize,
        revision: u64,
    },
    Delete {
        job: usize,
        number: i32,
    },
    DeleteJob(usize),
    Rename(usize, usize),
    SetIndexed(usize, bool),
}

const WORDS: [&str; 4] = ["alpha", "Beta", "gamma ray", ""];
const RESULTS: [&str; 6] = ["", "SUCCESS", "FAILURE", "UNSTABLE", "ABORTED", "NOT_BUILT"];

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        8 => (0..4usize, 1..400i32, 0..50i64, any::<bool>(), 0..6usize, 0..4usize, 0..3u64)
            .prop_map(|(job, number, ts, building, result, word, revision)| Op::Put {
                job, number, ts, building, result, word, revision,
            }),
        2 => (0..4usize, 1..400i32).prop_map(|(job, number)| Op::Delete { job, number }),
        1 => (0..4usize).prop_map(Op::DeleteJob),
        1 => (0..4usize, 0..4usize).prop_map(|(a, b)| Op::Rename(a, b)),
        1 => (0..4usize, any::<bool>()).prop_map(|(j, v)| Op::SetIndexed(j, v)),
    ]
}

fn filter() -> impl Strategy<Value = pb::BuildFilter> {
    (
        proptest::option::of(prop_oneof![
            Just("a".to_owned()),
            Just("BETA".to_owned()),
            Just("7".to_owned()),
            Just("FAIL".to_owned()),
        ]),
        any::<bool>(),
        proptest::collection::vec(0..6usize, 0..3),
        0..30i64,
        0..60i64,
    )
        .prop_map(|(search, ci, statuses, since, until)| pb::BuildFilter {
            search_folded: search.as_deref().unwrap_or("").to_lowercase(),
            search,
            case_insensitive: ci,
            statuses: statuses
                .into_iter()
                .map(|i| {
                    if i == 0 {
                        "BUILDING".into()
                    } else {
                        RESULTS[i].into()
                    }
                })
                .collect(),
            since_millis: since,
            until_millis: if until > since { until } else { 0 },
        })
}

#[derive(Default)]
struct Model {
    builds: BTreeMap<(String, i32), pb::BuildSummary>,
    heads: BTreeSet<String>,
    indexed: BTreeSet<String>,
}

impl Model {
    fn job_builds(&self, job: &str) -> Vec<pb::BuildSummary> {
        self.builds
            .iter()
            .filter(|((j, _), _)| j == job)
            .map(|(_, b)| b.clone())
            .collect()
    }

    fn apply(&mut self, op: &Op) -> Result<(), ()> {
        match op {
            Op::Put {
                job,
                number,
                ts,
                building,
                result,
                word,
                revision,
            } => {
                let job = JOBS[*job].to_owned();
                let b = summary(&job, *number, *ts, *building, *result, *word, *revision);
                self.heads.insert(job.clone());
                if let Some(old) = self.builds.get(&(job.clone(), *number)) {
                    if (b.building && !old.building)
                        || (b.revision != 0 && b.revision < old.revision)
                    {
                        return Ok(());
                    }
                }
                self.builds.insert((job, *number), b);
            }
            Op::Delete { job, number } => {
                self.builds.remove(&(JOBS[*job].to_owned(), *number));
            }
            Op::DeleteJob(job) => {
                let job = JOBS[*job];
                self.builds.retain(|(j, _), _| j != job);
                self.heads.remove(job);
                self.indexed.remove(job);
            }
            Op::Rename(a, b) => {
                let (old, new) = (JOBS[*a], JOBS[*b]);
                if old == new || !self.heads.contains(old) {
                    return Ok(());
                }
                if !self.job_builds(new).is_empty() {
                    return Err(());
                }
                let moved: Vec<_> = self.job_builds(old);
                self.builds.retain(|(j, _), _| j != old);
                for mut b in moved {
                    new.clone_into(&mut b.job);
                    self.builds.insert((new.to_owned(), b.number), b);
                }
                self.heads.remove(old);
                self.heads.insert(new.to_owned());
                if self.indexed.remove(old) {
                    self.indexed.insert(new.to_owned());
                } else {
                    self.indexed.remove(new);
                }
            }
            Op::SetIndexed(job, v) => {
                let job = JOBS[*job].to_owned();
                self.heads.insert(job.clone());
                if *v {
                    self.indexed.insert(job);
                } else {
                    self.indexed.remove(&job);
                }
            }
        }
        Ok(())
    }
}

fn summary(
    job: &str,
    number: i32,
    ts: i64,
    building: bool,
    result: usize,
    word: usize,
    revision: u64,
) -> pb::BuildSummary {
    let w = WORDS[word];
    pb::BuildSummary {
        job: job.into(),
        number,
        queue_id: i64::from(number) * 3,
        display_name: format!("#{number}"),
        description: (!w.is_empty()).then(|| w.to_owned()),
        description_folded: if w.to_lowercase() == w {
            String::new()
        } else {
            w.to_lowercase()
        },
        result: RESULTS[result].into(),
        building,
        timestamp_millis: ts,
        revision,
        ..pb::BuildSummary::default()
    }
}

async fn apply(store: &HistoryStore<MemoryStore>, op: &Op) -> Result<(), ()> {
    let r = match op {
        Op::Put {
            job,
            number,
            ts,
            building,
            result,
            word,
            revision,
        } => store
            .put_build(summary(
                JOBS[*job], *number, *ts, *building, *result, *word, *revision,
            ))
            .await
            .map(drop),
        Op::Delete { job, number } => store.delete_build(JOBS[*job], *number).await,
        Op::DeleteJob(job) => store.delete_job(JOBS[*job]).await,
        Op::Rename(a, b) => store.rename_job(JOBS[*a], JOBS[*b]).await,
        Op::SetIndexed(job, v) => store.set_indexed(JOBS[*job], *v).await,
    };
    r.map_err(drop)
}

fn cases() -> u32 {
    std::env::var("PROPTEST_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(64)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(cases()))]

    #[test]
    fn index_matches_the_model(
        ops in proptest::collection::vec(op(), 1..120),
        f in filter(),
        page in 1..40usize,
        budget in 1..300usize,
        job_mask in 1..16u8,
        cache_bytes in prop_oneof![Just(0usize), Just(4096usize), Just(64 << 20)],
    ) {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let store = HistoryStore::new(
                MemoryStore::new(),
                StoreOptions { cache_bytes, ..StoreOptions::default() },
            );
            let mut model = Model::default();
            for op in &ops {
                let expected = model.apply(op);
                let got = apply(&store, op).await;
                prop_assert_eq!(got, expected, "op {:?}", op);
            }
            let filter = BuildFilter::parse(Some(&f)).unwrap();
            for job in JOBS {
                // Job state.
                let state = store.job_state(job).await.unwrap();
                let builds = model.job_builds(job);
                prop_assert_eq!(state.exists, model.heads.contains(job));
                prop_assert_eq!(state.indexed, model.indexed.contains(job));
                prop_assert_eq!(state.build_count, builds.len() as u64);
                // Point reads.
                for b in &builds {
                    let got = store.get_build(job, b.number).await.unwrap();
                    prop_assert_eq!(got.as_ref(), Some(b));
                }
                // Paged, budgeted listing reaches exactly the matching builds, newest first.
                let mut want: Vec<i32> =
                    builds.iter().filter(|b| filter.matches(b)).map(|b| b.number).collect();
                want.reverse();
                let mut got = Vec::new();
                let mut older_than = 0;
                for _ in 0..10_000 {
                    let p = store
                        .list_builds(job, &filter, older_than, page, budget, false)
                        .await
                        .unwrap();
                    prop_assert!(p.builds.len() <= page);
                    got.extend(numbers(&p.builds));
                    if p.next_older_than == 0 {
                        break;
                    }
                    prop_assert!(older_than == 0 || p.next_older_than < older_than, "progress");
                    older_than = p.next_older_than;
                }
                prop_assert_eq!(got, want, "job {}", job);
            }
            // Cross-job search over a subset of jobs, paged to the end.
            let named: Vec<JobName> = JOBS
                .iter()
                .enumerate()
                .filter(|(i, _)| job_mask & (1 << i) != 0)
                .map(|(_, j)| JobName::parse(j).unwrap())
                .collect();
            let mut want: Vec<SearchKey> = model
                .builds
                .values()
                .filter(|b| named.iter().any(|j| j.as_str() == b.job) && filter.matches(b))
                .map(|b| SearchKey { timestamp_millis: b.timestamp_millis, job: b.job.clone(), number: b.number })
                .collect();
            want.sort();
            let mut got = Vec::new();
            let mut after = None;
            for _ in 0..10_000 {
                let p = store
                    .search_builds(&named, &filter, after.as_ref(), page, 1_000_000, false)
                    .await
                    .unwrap();
                prop_assert!(!p.too_broad);
                got.extend(p.builds.iter().map(|b| SearchKey {
                    timestamp_millis: b.timestamp_millis,
                    job: b.job.clone(),
                    number: b.number,
                }));
                match p.next {
                    Some(k) => after = Some(k),
                    None => break,
                }
            }
            prop_assert_eq!(got, want);
            Ok(())
        })?;
    }
}
