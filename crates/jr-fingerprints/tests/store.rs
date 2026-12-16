//! `FingerprintStore` over `MemoryStore` and `LocalFsStore`: round trips, byte-exact facets,
//! the pinned record format, and pagination.

// Test failures report by panicking.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::collections::BTreeSet;
use std::fmt::Write as _;

use bytes::Bytes;
use jr_fingerprints::{
    FingerprintError, FingerprintId, FingerprintStore, RECORD_FORMAT, StoreOptions, decode_record,
    encode_record,
};
use jr_proto::fingerprints::v1 as pb;
use jr_storage::{BlobStore, Key, LocalFsStore, MemoryStore};
use proptest::prelude::*;

const ID: &str = "d41d8cd98f00b204e9800998ecf8427e";

fn sample(id: &str) -> pb::Fingerprint {
    pb::Fingerprint {
        id: id.into(),
        timestamp_millis: 1_700_000_000_123,
        original: Some(pb::BuildPtr {
            job: "folder/producer".into(),
            number: 42,
        }),
        file_name: "target/app-1.0.jar".into(),
        usages: vec![
            pb::JobUsage {
                job: "folder/producer".into(),
                ranges: vec![pb::Range { start: 42, end: 43 }],
            },
            pb::JobUsage {
                job: "deploy".into(),
                // Not canonical on purpose: stored exactly as sent.
                ranges: vec![
                    pb::Range { start: 7, end: 8 },
                    pb::Range { start: 1, end: 3 },
                ],
            },
        ],
        facets: vec![
            b"<org.example.MyFacet><x>1</x></org.example.MyFacet>".to_vec(),
            vec![0, 0xff, 0xfe, b'\n', 0, 0x80],
            Vec::new(),
        ],
    }
}

fn mem() -> FingerprintStore<MemoryStore> {
    FingerprintStore::new(MemoryStore::new(), StoreOptions::default())
}

fn id(s: &str) -> FingerprintId {
    FingerprintId::parse(s).unwrap()
}

#[tokio::test]
async fn save_load_delete_round_trip() {
    let store = mem();
    let fp = sample(ID);
    assert_eq!(store.load(&id(ID)).await.unwrap(), None);
    store.save(&fp).await.unwrap();
    assert_eq!(store.load(&id(ID)).await.unwrap(), Some(fp.clone()));

    // Save replaces.
    let mut changed = fp.clone();
    changed.usages[1]
        .ranges
        .push(pb::Range { start: 9, end: 10 });
    store.save(&changed).await.unwrap();
    assert_eq!(store.load(&id(ID)).await.unwrap(), Some(changed));

    store.delete(&id(ID)).await.unwrap();
    assert_eq!(store.load(&id(ID)).await.unwrap(), None);
    // Deleting a missing record is not an error.
    store.delete(&id(ID)).await.unwrap();
}

#[tokio::test]
async fn local_fs_round_trip_and_layout() {
    let dir = tempfile::tempdir().unwrap();
    let backend = LocalFsStore::open(dir.path()).await.unwrap();
    let store = FingerprintStore::new(backend, StoreOptions::default());
    let fp = sample(ID);
    store.save(&fp).await.unwrap();
    assert!(dir.path().join("fp/d4/1d").join(ID).is_file());
    assert_eq!(store.load(&id(ID)).await.unwrap(), Some(fp));
    store.check().await.unwrap();
}

#[tokio::test]
async fn facets_are_byte_exact() {
    let store = mem();
    let mut fp = sample(ID);
    // Every byte value, plus a large facet.
    fp.facets = vec![(0..=255u8).collect(), vec![0xa5; 300_000]];
    store.save(&fp).await.unwrap();
    let back = store.load(&id(ID)).await.unwrap().unwrap();
    assert_eq!(back.facets, fp.facets);
}

#[tokio::test]
async fn save_rejects_bad_ids_and_large_records() {
    let store = FingerprintStore::new(
        MemoryStore::new(),
        StoreOptions {
            max_record_bytes: 1024,
            ..StoreOptions::default()
        },
    );
    let err = store
        .save(&sample("D41D8CD98F00B204E9800998ECF8427E"))
        .await;
    assert!(matches!(err, Err(FingerprintError::InvalidId(_))));
    let mut big = sample(ID);
    big.facets = vec![vec![1; 2048]];
    let err = store.save(&big).await;
    assert!(matches!(
        err,
        Err(FingerprintError::TooLarge { max: 1024, .. })
    ));
    assert_eq!(store.load(&id(ID)).await.unwrap(), None);
}

#[tokio::test]
async fn corrupt_and_foreign_records_are_reported() {
    let backend = MemoryStore::new();
    let key = id(ID).key().unwrap();
    backend
        .put(&key, Bytes::from_static(b"\xff\xff\xff"))
        .await
        .unwrap();
    let store = FingerprintStore::new(backend.clone(), StoreOptions::default());
    assert!(matches!(
        store.load(&id(ID)).await,
        Err(FingerprintError::Corrupt { .. })
    ));
    // A valid record stored under another id's key.
    backend
        .put(
            &key,
            encode_record(&sample("00000000000000000000000000000000")),
        )
        .await
        .unwrap();
    assert!(matches!(
        store.load(&id(ID)).await,
        Err(FingerprintError::Corrupt { .. })
    ));
}

/// Rule R9: the stored form is pinned. Changing it needs a new `RECORD_FORMAT` and continued
/// reading of version 1.
#[test]
fn record_format_is_pinned() {
    let fp = pb::Fingerprint {
        id: "0123456789abcdef0123456789abcdef".into(),
        timestamp_millis: 1000,
        original: Some(pb::BuildPtr {
            job: "a".into(),
            number: 2,
        }),
        file_name: "f".into(),
        usages: vec![pb::JobUsage {
            job: "a".into(),
            ranges: vec![pb::Range { start: 2, end: 4 }],
        }],
        facets: vec![vec![0xab]],
    };
    let bytes = encode_record(&fp);
    let hex = bytes.iter().fold(String::new(), |mut out, b| {
        let _ = write!(out, "{b:02x}");
        out
    });
    assert_eq!(RECORD_FORMAT, 1);
    assert_eq!(
        hex,
        concat!(
            "0801", // format_version = 1
            "123d", // fingerprint, 61 bytes
            "0a20",
            "3031323334353637383961626364656630313233343536373839616263646566", // id
            "10e807", // timestamp_millis = 1000
            "1a05",
            "0a0161",
            "1002", // original {job "a", number 2}
            "2201",
            "66", // file_name "f"
            "2a09",
            "0a0161",
            "1204",
            "0802",
            "1004", // usages [{a, [2,4)}]
            "3201",
            "ab", // facets [[0xab]]
        )
    );
    assert_eq!(decode_record("k", &bytes).unwrap(), fp);
}

#[test]
fn unknown_and_missing_format_versions_are_refused() {
    // format_version = 2, no payload.
    assert!(matches!(
        decode_record("k", &[0x08, 0x02]),
        Err(FingerprintError::UnsupportedFormat { version: 2, .. })
    ));
    // No format_version at all.
    assert!(matches!(
        decode_record("k", &[]),
        Err(FingerprintError::Corrupt { .. })
    ));
}

/// Reads every page and returns all ids in order.
async fn list_all<S: BlobStore>(store: &FingerprintStore<S>, page: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut after: Option<FingerprintId> = None;
    for _ in 0..100_000 {
        let p = store.list(after.as_ref(), page).await.unwrap();
        assert!(p.ids.len() <= page);
        out.extend(p.ids.iter().map(|i| i.as_str().to_owned()));
        match p.next {
            Some(n) => after = Some(n),
            None => return out,
        }
    }
    panic!("listing did not end");
}

#[tokio::test]
async fn empty_store_lists_nothing() {
    let store = mem();
    assert_eq!(list_all(&store, 10).await, Vec::<String>::new());
}

#[tokio::test]
async fn listing_bounds_storage_work_per_call() {
    let store = FingerprintStore::new(
        MemoryStore::new(),
        StoreOptions {
            max_shards_per_list: 4,
            ..StoreOptions::default()
        },
    );
    store
        .save(&sample("ff000000000000000000000000000000"))
        .await
        .unwrap();
    // First call reads shards 00..03 only: empty, but not finished.
    let first = store.list(None, 100).await.unwrap();
    assert_eq!(first.ids, []);
    assert_eq!(
        first.next.as_ref().map(FingerprintId::as_str),
        Some("03ffffffffffffffffffffffffffffff")
    );
    assert_eq!(
        list_all(&store, 100).await,
        ["ff000000000000000000000000000000"]
    );
}

#[tokio::test]
async fn listing_skips_foreign_keys() {
    let backend = MemoryStore::new();
    for k in [
        "fp/d4/1d/not-an-id",
        "fp/d4/xx/d41d8cd98f00b204e9800998ecf8427e",
        "fp/d4",
    ] {
        backend
            .put(&Key::new(k).unwrap(), Bytes::new())
            .await
            .unwrap();
    }
    let store = FingerprintStore::new(backend, StoreOptions::default());
    store.save(&sample(ID)).await.unwrap();
    assert_eq!(list_all(&store, 10).await, [ID]);
}

#[tokio::test]
async fn deletes_during_iteration_skip_and_repeat_nothing() {
    let store = mem();
    let ids: Vec<String> = (0u32..300)
        .map(|i| format!("{:032x}", u128::from(i) * 0x0123_4567_89ab_cdef_0123_4567))
        .collect();
    for i in &ids {
        store.save(&sample(i)).await.unwrap();
    }
    // Iterate like FingerprintCleanupThread: delete every other id as it is seen.
    let mut seen = Vec::new();
    let mut after: Option<FingerprintId> = None;
    loop {
        let p = store.list(after.as_ref(), 7).await.unwrap();
        for (n, i) in p.ids.iter().enumerate() {
            if n % 2 == 0 {
                store.delete(i).await.unwrap();
            }
            seen.push(i.as_str().to_owned());
        }
        match p.next {
            Some(n) => after = Some(n),
            None => break,
        }
    }
    let mut expected = ids.clone();
    expected.sort();
    expected.dedup();
    assert_eq!(seen, expected);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// Every stored id is listed exactly once, in order, whatever the page size and shard cap.
    #[test]
    fn pagination_covers_every_id_once(
        ids in proptest::collection::btree_set("[0-9a-f]{32}", 0..120),
        clustered in proptest::collection::btree_set("0[0-3][0-9a-f]{30}", 0..40),
        page in 1usize..25,
        shards in 1usize..300,
    ) {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let all: BTreeSet<String> = ids.union(&clustered).cloned().collect();
        let listed = rt.block_on(async {
            let store = FingerprintStore::new(
                MemoryStore::new(),
                StoreOptions { max_shards_per_list: shards, ..StoreOptions::default() },
            );
            for i in &all {
                store.save(&sample(i)).await.unwrap();
            }
            list_all(&store, page).await
        });
        let expected: Vec<String> = all.into_iter().collect();
        prop_assert_eq!(listed, expected);
    }
}
