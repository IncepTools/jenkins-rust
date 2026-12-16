//! gRPC API tests: a real server on `127.0.0.1:0` over a `MemoryStore`, called through the
//! generated `jr-proto` client, the same way the Java adapter calls it.

// Test failures report by panicking.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use jr_fingerprints::{
    FingerprintServiceConfig, FingerprintStore, FingerprintsService, ServeOptions, StoreOptions,
};
use jr_proto::common::v1 as info_pb;
use jr_proto::fingerprints::v1 as pb;
use jr_storage::MemoryStore;
use pb::fingerprint_service_client::FingerprintServiceClient;
use tonic::Code;
use tonic::transport::Channel;

type Client = FingerprintServiceClient<Channel>;

const ID: &str = "9e107d9d372bb6826bd81d3542a419d6";

async fn start_with(store: StoreOptions, api: FingerprintServiceConfig) -> (Client, String) {
    let store = FingerprintStore::new(MemoryStore::new(), store);
    let service = FingerprintsService::new(store, api);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(jr_fingerprints::serve(
        listener,
        service,
        ServeOptions::default(),
        std::future::pending(),
    ));
    let client = FingerprintServiceClient::connect(addr.clone())
        .await
        .unwrap()
        .max_decoding_message_size(16 << 20)
        .max_encoding_message_size(16 << 20);
    (client, addr)
}

async fn start() -> Client {
    start_with(StoreOptions::default(), FingerprintServiceConfig::default())
        .await
        .0
}

fn fingerprint(id: &str) -> pb::Fingerprint {
    pb::Fingerprint {
        id: id.into(),
        timestamp_millis: 1_600_000_000_000,
        original: None,
        file_name: "lib/ünïcode name.so".into(),
        usages: vec![pb::JobUsage {
            job: "team/build".into(),
            ranges: vec![
                pb::Range { start: 1, end: 4 },
                pb::Range { start: 9, end: 10 },
            ],
        }],
        facets: vec![b"<facet/>".to_vec(), vec![0, 1, 2, 255]],
    }
}

async fn save(c: &mut Client, fp: pb::Fingerprint) -> Result<(), tonic::Status> {
    c.save(pb::SaveRequest {
        fingerprint: Some(fp),
    })
    .await
    .map(drop)
}

async fn load(c: &mut Client, id: &str) -> pb::LoadResponse {
    c.load(pb::LoadRequest { id: id.into() })
        .await
        .unwrap()
        .into_inner()
}

#[tokio::test]
async fn save_load_delete_over_grpc() {
    let mut c = start().await;
    let missing = load(&mut c, ID).await;
    assert!(!missing.found);
    assert!(missing.fingerprint.is_none());

    let fp = fingerprint(ID);
    save(&mut c, fp.clone()).await.unwrap();
    let got = load(&mut c, ID).await;
    assert!(got.found);
    assert_eq!(got.fingerprint, Some(fp));

    c.delete(pb::DeleteRequest { id: ID.into() }).await.unwrap();
    assert!(!load(&mut c, ID).await.found);
    // Deleting again is not an error.
    c.delete(pb::DeleteRequest { id: ID.into() }).await.unwrap();
}

#[tokio::test]
async fn invalid_requests_are_rejected() {
    let mut c = start().await;
    let err = c
        .load(pb::LoadRequest { id: "../x".into() })
        .await
        .unwrap_err();
    assert_eq!(err.code(), Code::InvalidArgument);
    let err = c
        .delete(pb::DeleteRequest {
            id: ID.to_uppercase(),
        })
        .await
        .unwrap_err();
    assert_eq!(err.code(), Code::InvalidArgument);
    let err = c
        .save(pb::SaveRequest { fingerprint: None })
        .await
        .unwrap_err();
    assert_eq!(err.code(), Code::InvalidArgument);
    let err = save(&mut c, fingerprint("short")).await.unwrap_err();
    assert_eq!(err.code(), Code::InvalidArgument);
    let err = c
        .list(pb::ListRequest {
            page_token: "not-a-token".into(),
            page_size: 0,
        })
        .await
        .unwrap_err();
    assert_eq!(err.code(), Code::InvalidArgument);
}

#[tokio::test]
async fn oversized_record_is_rejected() {
    let (mut c, _) = start_with(
        StoreOptions {
            max_record_bytes: 1000,
            ..StoreOptions::default()
        },
        FingerprintServiceConfig::default(),
    )
    .await;
    let mut fp = fingerprint(ID);
    fp.facets = vec![vec![7; 2000]];
    let err = save(&mut c, fp).await.unwrap_err();
    assert_eq!(err.code(), Code::InvalidArgument);
    // Far above the transport limit (record limit + 64 KiB): refused before decoding.
    let mut huge = fingerprint(ID);
    huge.facets = vec![vec![7; 1 << 20]];
    let err = save(&mut c, huge).await.unwrap_err();
    assert_eq!(err.code(), Code::OutOfRange, "{err:?}");
}

#[tokio::test]
async fn is_ready_and_info() {
    let (mut c, addr) =
        start_with(StoreOptions::default(), FingerprintServiceConfig::default()).await;
    let ready = c
        .is_ready(pb::IsReadyRequest {})
        .await
        .unwrap()
        .into_inner();
    assert!(ready.ready);

    let mut info = info_pb::info_service_client::InfoServiceClient::connect(addr)
        .await
        .unwrap();
    let got = info
        .get_info(info_pb::GetInfoRequest {})
        .await
        .unwrap()
        .into_inner();
    assert_eq!(got.service, "jr-fingerprints");
    assert!(got.api_packages.iter().any(|p| p == "jr.fingerprints.v1"));
}

#[tokio::test]
async fn is_ready_is_false_after_shutdown_begins() {
    let store = FingerprintStore::new(MemoryStore::new(), StoreOptions::default());
    let service = FingerprintsService::new(store, FingerprintServiceConfig::default());
    let stopper = service.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(jr_fingerprints::serve(
        listener,
        service,
        ServeOptions::default(),
        std::future::pending(),
    ));
    let mut c = FingerprintServiceClient::connect(addr).await.unwrap();
    assert!(
        c.is_ready(pb::IsReadyRequest {})
            .await
            .unwrap()
            .into_inner()
            .ready
    );
    stopper.begin_shutdown();
    assert!(
        !c.is_ready(pb::IsReadyRequest {})
            .await
            .unwrap()
            .into_inner()
            .ready
    );
}

#[tokio::test]
async fn list_pages_cover_every_id_once() {
    let (mut c, _) = start_with(
        StoreOptions {
            max_shards_per_list: 8,
            ..StoreOptions::default()
        },
        FingerprintServiceConfig {
            default_page_size: 5,
            max_page_size: 9,
            max_concurrent_streams: 16,
        },
    )
    .await;
    let mut ids: Vec<String> = (0u8..=255)
        .step_by(3)
        .map(|b| format!("{b:02x}{}", "0123456789abcdef0123456789abcd"))
        .collect();
    ids.push(ID.into());
    for id in &ids {
        save(&mut c, fingerprint(id)).await.unwrap();
    }
    ids.sort();

    for page_size in [0, 4, 100] {
        let mut seen = Vec::new();
        let mut token = String::new();
        let mut calls = 0;
        loop {
            let page = c
                .list(pb::ListRequest {
                    page_token: token.clone(),
                    page_size,
                })
                .await
                .unwrap()
                .into_inner();
            let cap = match page_size {
                0 => 5,
                n => n.min(9),
            };
            assert!(page.ids.len() <= cap as usize);
            seen.extend(page.ids);
            calls += 1;
            assert!(calls < 1000);
            if page.next_page_token.is_empty() {
                break;
            }
            token = page.next_page_token;
        }
        assert_eq!(seen, ids, "page_size {page_size}");
    }
}
