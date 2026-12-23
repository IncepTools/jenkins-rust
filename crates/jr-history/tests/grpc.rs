//! gRPC API tests: a real server on `127.0.0.1:0` over a `MemoryStore`, called through the
//! generated `jr-proto` client, the same way the Java adapter calls it.

// Test failures report by panicking.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use common::build;
use jr_history::{HistoryApi, HistoryServiceConfig, HistoryStore, ServeOptions, StoreOptions};
use jr_proto::common::v1 as info_pb;
use jr_proto::history::v1 as pb;
use jr_storage::MemoryStore;
use pb::history_service_client::HistoryServiceClient;
use tonic::Code;
use tonic::transport::Channel;

type Client = HistoryServiceClient<Channel>;

async fn start_with(api: HistoryServiceConfig) -> (Client, String) {
    let store = HistoryStore::new(MemoryStore::new(), StoreOptions::default());
    let service = HistoryApi::new(store, api);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(jr_history::serve(
        listener,
        service,
        ServeOptions::default(),
        std::future::pending(),
    ));
    let client = HistoryServiceClient::connect(addr.clone()).await.unwrap();
    (client, addr)
}

async fn start() -> Client {
    start_with(HistoryServiceConfig::default()).await.0
}

async fn put(c: &mut Client, b: pb::BuildSummary) -> bool {
    c.put_build(pb::PutBuildRequest { build: Some(b) })
        .await
        .unwrap()
        .into_inner()
        .applied
}

#[tokio::test]
async fn write_read_round_trip() {
    let mut c = start().await;
    let mut b = build("folder/app", 3, 100);
    b.description = Some("Release <b>1.0</b>".into());
    b.description_folded = "release <b>1.0</b>".into();
    assert!(put(&mut c, b.clone()).await);
    let got = c
        .get_build(pb::GetBuildRequest {
            job: "folder/app".into(),
            number: 3,
        })
        .await
        .unwrap()
        .into_inner();
    assert!(got.found);
    assert_eq!(got.build, Some(b));
    let missing = c
        .get_build(pb::GetBuildRequest {
            job: "folder/app".into(),
            number: 4,
        })
        .await
        .unwrap()
        .into_inner();
    assert!(!missing.found && missing.build.is_none());

    c.set_job_indexed(pb::SetJobIndexedRequest {
        job: "folder/app".into(),
        indexed: true,
    })
    .await
    .unwrap();
    let job = c
        .get_job(pb::GetJobRequest {
            job: "folder/app".into(),
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(
        job,
        pb::GetJobResponse {
            exists: true,
            indexed: true,
            build_count: 1,
            newest_number: 3,
            oldest_number: 3,
        }
    );
}

#[tokio::test]
async fn list_filters_and_pages() {
    let mut c = start().await;
    for n in 1..=50 {
        let mut b = build("app", n, i64::from(n));
        if n % 10 == 0 {
            b.result = "FAILURE".into();
        }
        put(&mut c, b).await;
    }
    let req = |older_than| pb::ListBuildsRequest {
        job: "app".into(),
        filter: Some(pb::BuildFilter {
            statuses: vec!["FAILURE".into()],
            ..pb::BuildFilter::default()
        }),
        older_than,
        limit: 2,
        summaries_only: true,
    };
    let p1 = c.list_builds(req(0)).await.unwrap().into_inner();
    assert_eq!(
        p1.builds.iter().map(|b| b.number).collect::<Vec<_>>(),
        [50, 40]
    );
    assert_eq!(p1.next_older_than, 40);
    let p2 = c.list_builds(req(40)).await.unwrap().into_inner();
    assert_eq!(
        p2.builds.iter().map(|b| b.number).collect::<Vec<_>>(),
        [30, 20]
    );
    // The default page size is the history widget's 30.
    let all = c
        .list_builds(pb::ListBuildsRequest {
            job: "app".into(),
            ..pb::ListBuildsRequest::default()
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(all.builds.len(), 30);
    assert!(!all.indexed);
}

#[tokio::test]
async fn case_insensitive_search_uses_the_adapters_folding() {
    let mut c = start().await;
    let mut b = build("app", 1, 1);
    b.search_values.push(pb::SearchValue {
        text: "Feature-X".into(),
        folded: "feature-x".into(),
        exact: false,
    });
    put(&mut c, b).await;
    let search = |s: &str, ci| pb::ListBuildsRequest {
        job: "app".into(),
        filter: Some(pb::BuildFilter {
            search: Some(s.into()),
            case_insensitive: ci,
            search_folded: s.to_lowercase(),
            ..pb::BuildFilter::default()
        }),
        ..pb::ListBuildsRequest::default()
    };
    for (s, ci, hits) in [
        ("FEATURE", true, 1),
        ("FEATURE", false, 0),
        ("Feature", false, 1),
    ] {
        let resp = c.list_builds(search(s, ci)).await.unwrap().into_inner();
        assert_eq!(resp.builds.len(), hits, "{s} {ci}");
    }
}

#[tokio::test]
async fn search_across_named_jobs_only() {
    let mut c = start().await;
    for job in ["a", "b", "hidden"] {
        for n in 1..=3 {
            put(&mut c, build(job, n, i64::from(n) * 10)).await;
        }
    }
    let resp = c
        .search_builds(pb::SearchBuildsRequest {
            jobs: vec!["b".into(), "a".into(), "a".into()],
            limit: 4,
            ..pb::SearchBuildsRequest::default()
        })
        .await
        .unwrap()
        .into_inner();
    let got: Vec<(String, i32)> = resp
        .builds
        .iter()
        .map(|b| (b.job.clone(), b.number))
        .collect();
    assert_eq!(
        got,
        [
            ("a".into(), 3),
            ("b".into(), 3),
            ("a".into(), 2),
            ("b".into(), 2)
        ]
    );
    let next = resp.next.clone().unwrap();
    assert_eq!((next.job.as_str(), next.number), ("b", 2));
    let second = c
        .search_builds(pb::SearchBuildsRequest {
            jobs: vec!["a".into(), "b".into()],
            after: Some(next),
            limit: 4,
            ..pb::SearchBuildsRequest::default()
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(second.builds.len(), 2);
    assert!(second.next.is_none());
    assert!(
        second
            .builds
            .iter()
            .chain(&resp.builds)
            .all(|b| b.job != "hidden")
    );
    assert_eq!(second.not_indexed, ["a", "b"]);
}

#[tokio::test]
async fn delete_and_rename() {
    let mut c = start().await;
    put(&mut c, build("old", 1, 1)).await;
    put(&mut c, build("old", 2, 1)).await;
    c.delete_build(pb::DeleteBuildRequest {
        job: "old".into(),
        number: 1,
    })
    .await
    .unwrap();
    c.rename_job(pb::RenameJobRequest {
        old_job: "old".into(),
        new_job: "new".into(),
    })
    .await
    .unwrap();
    put(&mut c, build("taken", 1, 1)).await;
    let err = c
        .rename_job(pb::RenameJobRequest {
            old_job: "new".into(),
            new_job: "taken".into(),
        })
        .await
        .unwrap_err();
    assert_eq!(err.code(), Code::FailedPrecondition);
    let job = c
        .get_job(pb::GetJobRequest { job: "new".into() })
        .await
        .unwrap()
        .into_inner();
    assert_eq!((job.build_count, job.newest_number), (1, 2));
    c.delete_job(pb::DeleteJobRequest { job: "new".into() })
        .await
        .unwrap();
    let job = c
        .get_job(pb::GetJobRequest { job: "new".into() })
        .await
        .unwrap()
        .into_inner();
    assert!(!job.exists);
}

#[tokio::test]
async fn invalid_requests_are_invalid_argument() {
    let (mut c, _) = start_with(HistoryServiceConfig {
        max_search_jobs: 2,
        ..HistoryServiceConfig::default()
    })
    .await;
    let err = c
        .put_build(pb::PutBuildRequest { build: None })
        .await
        .unwrap_err();
    assert_eq!(err.code(), Code::InvalidArgument);
    let err = c
        .put_build(pb::PutBuildRequest {
            build: Some(build("app", 0, 1)),
        })
        .await
        .unwrap_err();
    assert_eq!(err.code(), Code::InvalidArgument);
    let mut big = build("app", 1, 1);
    big.description = Some("x".repeat(70 * 1024));
    let err = c
        .put_build(pb::PutBuildRequest { build: Some(big) })
        .await
        .unwrap_err();
    assert_eq!(err.code(), Code::InvalidArgument);
    let err = c
        .list_builds(pb::ListBuildsRequest {
            job: "app".into(),
            filter: Some(pb::BuildFilter {
                statuses: vec!["GREEN".into()],
                ..pb::BuildFilter::default()
            }),
            ..pb::ListBuildsRequest::default()
        })
        .await
        .unwrap_err();
    assert_eq!(err.code(), Code::InvalidArgument);
    for jobs in [vec![], vec!["a".into(), "b".into(), "c".into()]] {
        let err = c
            .search_builds(pb::SearchBuildsRequest {
                jobs,
                ..pb::SearchBuildsRequest::default()
            })
            .await
            .unwrap_err();
        assert_eq!(err.code(), Code::InvalidArgument);
    }
    let err = c
        .get_job(pb::GetJobRequest { job: String::new() })
        .await
        .unwrap_err();
    assert_eq!(err.code(), Code::InvalidArgument);
}

#[tokio::test]
async fn ready_health_and_info() {
    let (mut c, addr) = start_with(HistoryServiceConfig::default()).await;
    assert!(
        c.is_ready(pb::IsReadyRequest {})
            .await
            .unwrap()
            .into_inner()
            .ready
    );
    let mut info = info_pb::info_service_client::InfoServiceClient::connect(addr.clone())
        .await
        .unwrap();
    let i = info
        .get_info(info_pb::GetInfoRequest {})
        .await
        .unwrap()
        .into_inner();
    assert_eq!(i.service, "jr-history");
    assert!(i.api_packages.contains(&"jr.history.v1".to_owned()));
    let channel = Channel::from_shared(addr).unwrap().connect().await.unwrap();
    let mut health = tonic_health::pb::health_client::HealthClient::new(channel);
    let status = health
        .check(tonic_health::pb::HealthCheckRequest {
            service: jr_history::HISTORY_SERVICE_NAME.into(),
        })
        .await
        .unwrap()
        .into_inner()
        .status;
    assert_eq!(status, tonic_health::ServingStatus::Serving as i32);
}

/// Guards the round trip of every history call. tonic ignores its `tcp_nodelay` option for
/// `serve_with_incoming_shutdown`, so the port accepted connections with Nagle's algorithm on
/// and a unary answer to the Java adapter's client could wait up to 40 ms for a delayed TCP
/// acknowledgement (measured on `jr-logd` and `jr-events`, 2026-12-20 stock-versus-migrated
/// comparison). The server now accepts through `jr_common::grpc_incoming`.
///
/// tonic's own client acknowledges promptly, so this test does **not** fail without the fix: it
/// keeps the round trip small. `TCP_NODELAY` on every accepted connection is pinned by
/// `accepted_connections_have_nodelay` in `jr_common::grpc`.
#[tokio::test]
async fn unary_answers_are_not_held_back_by_nagle() {
    let mut c = start().await;
    put(&mut c, build("app", 1, 1)).await;
    let mut times = Vec::new();
    for _ in 0..41 {
        let started = std::time::Instant::now();
        let got = c
            .get_build(pb::GetBuildRequest {
                job: "app".into(),
                number: 1,
            })
            .await
            .unwrap()
            .into_inner();
        assert!(got.found);
        times.push(started.elapsed());
    }
    times.sort();
    let median = times[times.len() / 2];
    assert!(
        median < std::time::Duration::from_millis(8),
        "median GetBuild round trip {median:?}: answers wait for delayed TCP acknowledgements"
    );
}
