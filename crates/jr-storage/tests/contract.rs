//! Contract tests: every `BlobStore` backend must pass exactly the same tests.
//! When a new backend is added, add one line to `backends!` below.

// Test failures report by panicking.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use bytes::Bytes;
use jr_storage::{BlobStore, Key, LocalFsStore, MemoryStore};

fn k(s: &str) -> Key {
    Key::new(s).unwrap()
}

async fn put_get_roundtrip(store: impl BlobStore) {
    store
        .put(&k("a/b/c.bin"), Bytes::from_static(b"hello"))
        .await
        .unwrap();
    assert_eq!(
        store.get(&k("a/b/c.bin")).await.unwrap().as_deref(),
        Some(&b"hello"[..])
    );
}

async fn missing_is_none(store: impl BlobStore) {
    assert!(store.get(&k("nope")).await.unwrap().is_none());
}

async fn put_replaces(store: impl BlobStore) {
    store
        .put(&k("x"), Bytes::from_static(b"one"))
        .await
        .unwrap();
    store
        .put(&k("x"), Bytes::from_static(b"two"))
        .await
        .unwrap();
    assert_eq!(
        store.get(&k("x")).await.unwrap().as_deref(),
        Some(&b"two"[..])
    );
}

async fn empty_blob_roundtrip(store: impl BlobStore) {
    store.put(&k("empty"), Bytes::new()).await.unwrap();
    assert_eq!(
        store.get(&k("empty")).await.unwrap().as_deref(),
        Some(&b""[..])
    );
}

async fn delete_is_idempotent(store: impl BlobStore) {
    store.put(&k("d"), Bytes::from_static(b"1")).await.unwrap();
    store.delete(&k("d")).await.unwrap();
    store.delete(&k("d")).await.unwrap();
    assert!(store.get(&k("d")).await.unwrap().is_none());
}

async fn list_by_prefix_sorted(store: impl BlobStore) {
    for key in ["p/2", "p/1", "q/1", "p/sub/3"] {
        store.put(&k(key), Bytes::from_static(b".")).await.unwrap();
    }
    let got: Vec<String> = store
        .list(&k("p"))
        .await
        .unwrap()
        .iter()
        .map(|k| k.as_str().to_owned())
        .collect();
    assert_eq!(got, ["p/1", "p/2", "p/sub/3"]);
}

/// `list` takes a plain string prefix, not whole path segments: `logs/x/1` also matches
/// `logs/x/10/...`. Object stores list by segment natively, so this pins the trait's meaning.
async fn list_prefix_is_string_prefix(store: impl BlobStore) {
    for key in [
        "logs/x/1/a",
        "logs/x/10/a",
        "logs/x/2/a",
        "logs/y/1/a",
        "logsx",
    ] {
        store.put(&k(key), Bytes::from_static(b".")).await.unwrap();
    }
    let names =
        |keys: Vec<Key>| -> Vec<String> { keys.iter().map(|k| k.as_str().to_owned()).collect() };
    assert_eq!(
        names(store.list(&k("logs/x/1")).await.unwrap()),
        ["logs/x/1/a", "logs/x/10/a"]
    );
    assert_eq!(
        names(store.list(&k("logs")).await.unwrap()),
        [
            "logs/x/1/a",
            "logs/x/10/a",
            "logs/x/2/a",
            "logs/y/1/a",
            "logsx"
        ]
    );
    assert_eq!(
        names(store.list(&k("nothing/here")).await.unwrap()),
        [] as [&str; 0]
    );
}

macro_rules! backends {
    ($($test:ident),* $(,)?) => {
        mod memory {
            use super::*;
            $( #[tokio::test] async fn $test() { super::$test(MemoryStore::new()).await; } )*
        }
        mod local_fs {
            use super::*;
            $( #[tokio::test] async fn $test() {
                let dir = tempfile::tempdir().unwrap();
                super::$test(LocalFsStore::open(dir.path()).await.unwrap()).await;
            } )*
        }
        #[cfg(feature = "object-store")]
        mod object_store_in_memory {
            $( #[tokio::test] async fn $test() {
                let store = jr_storage::object_store::memory::InMemory::new();
                super::$test(jr_storage::ObjectStoreBackend::new(std::sync::Arc::new(store))).await;
            } )*
        }
        #[cfg(feature = "object-store")]
        mod object_store_local_fs {
            $( #[tokio::test] async fn $test() {
                let dir = tempfile::tempdir().unwrap();
                let store =
                    jr_storage::object_store::local::LocalFileSystem::new_with_prefix(dir.path())
                        .unwrap();
                super::$test(jr_storage::ObjectStoreBackend::new(std::sync::Arc::new(store))).await;
            } )*
        }
    };
}

backends!(
    put_get_roundtrip,
    missing_is_none,
    put_replaces,
    empty_blob_roundtrip,
    delete_is_idempotent,
    list_by_prefix_sorted,
    list_prefix_is_string_prefix,
);
