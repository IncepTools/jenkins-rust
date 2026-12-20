//! Pins the meaning of `BlobStore::list` now that backends only descend into the part of the
//! tree that can match the prefix: the results must be exactly "every key that starts with the
//! prefix, sorted", the same as filtering a full listing.

// Test failures report by panicking.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use bytes::Bytes;
use jr_storage::{BlobStore, Key, LocalFsStore, MemoryStore, StorageError};

fn k(s: &str) -> Key {
    Key::new(s).unwrap()
}

fn names(keys: Vec<Key>) -> Vec<String> {
    keys.into_iter().map(|k| k.as_str().to_owned()).collect()
}

/// Keys chosen so that partial last segments, sibling directories, deep subtrees and
/// byte-order sorting all matter. No key is a "directory" of another, so every backend can
/// hold all of them.
const KEYS: &[&str] = &[
    "a/b/c",
    "a/b/c.txt",
    "a/b/cd/e",
    "a/b/cd/f/g",
    "a/b/d/c",
    "a/bc",
    "a/bz/c",
    "ab",
    "B/x",
    "_/y",
    "builds/j1/1/manifest.json",
    "builds/j1/10/manifest.json",
    "builds/j1/100/files/x",
    "builds/j1/2/manifest.json",
    "builds/j2/1/manifest.json",
];

/// Prefixes that are whole directories, partial segments, exact keys, missing paths and
/// paths through a key that is a blob.
const PREFIXES: &[&str] = &[
    "a",
    "a/b",
    "a/b/c",
    "a/b/cd",
    "a/b/cd/f",
    "a/b/c.txt",
    "a/bc",
    "a/b/c/deeper",
    "ab/x",
    "b",
    "B",
    "_",
    "builds",
    "builds/j1",
    "builds/j1/1",
    "builds/j1/10",
    "builds/j3",
    "missing/dir",
    "z",
];

async fn put_all(store: &impl BlobStore) {
    for key in KEYS {
        store.put(&k(key), Bytes::from_static(b".")).await.unwrap();
    }
}

/// For every prefix, `list` equals a brute-force filter of all keys, in sorted order.
async fn list_equals_filtered_full_set(store: impl BlobStore) {
    put_all(&store).await;
    let mut all: Vec<String> = KEYS.iter().map(|s| (*s).to_owned()).collect();
    all.sort();
    for prefix in PREFIXES {
        let want: Vec<String> = all
            .iter()
            .filter(|key| key.starts_with(prefix))
            .cloned()
            .collect();
        assert_eq!(
            names(store.list(&k(prefix)).await.unwrap()),
            want,
            "prefix {prefix:?}"
        );
    }
}

/// A partial last segment matches files and directories in the same directory, and the
/// whole subtree under a matching directory.
async fn partial_segment_matches_siblings_and_subtrees(store: impl BlobStore) {
    put_all(&store).await;
    assert_eq!(
        names(store.list(&k("a/b/c")).await.unwrap()),
        ["a/b/c", "a/b/c.txt", "a/b/cd/e", "a/b/cd/f/g"]
    );
    assert_eq!(
        names(store.list(&k("builds/j1/1")).await.unwrap()),
        [
            "builds/j1/1/manifest.json",
            "builds/j1/10/manifest.json",
            "builds/j1/100/files/x"
        ]
    );
}

/// A prefix that goes through a blob (as if the blob were a directory) matches nothing.
async fn prefix_through_a_blob_is_empty(store: impl BlobStore) {
    put_all(&store).await;
    assert_eq!(
        names(store.list(&k("a/bc/x")).await.unwrap()),
        [] as [&str; 0]
    );
}

/// Two levels through a blob. Not run for `object_store::local::LocalFileSystem`: its listing
/// fails with `NotADirectory` there, before and after the narrowed listing (an upstream
/// quirk of that test-only backend, kept as is rather than hidden).
async fn prefix_two_levels_through_a_blob_is_empty(store: impl BlobStore) {
    put_all(&store).await;
    assert_eq!(
        names(store.list(&k("ab/x/y")).await.unwrap()),
        [] as [&str; 0]
    );
}

#[tokio::test]
async fn two_levels_through_a_blob_memory() {
    prefix_two_levels_through_a_blob_is_empty(MemoryStore::new()).await;
}

#[tokio::test]
async fn two_levels_through_a_blob_local_fs() {
    let dir = tempfile::tempdir().unwrap();
    prefix_two_levels_through_a_blob_is_empty(LocalFsStore::open(dir.path()).await.unwrap()).await;
}

#[cfg(feature = "object-store")]
#[tokio::test]
async fn two_levels_through_a_blob_object_store_in_memory() {
    let store = jr_storage::object_store::memory::InMemory::new();
    prefix_two_levels_through_a_blob_is_empty(jr_storage::ObjectStoreBackend::new(
        std::sync::Arc::new(store),
    ))
    .await;
}

/// Sorting is by bytes: upper case before `_` before lower case. No two keys differ only by
/// case, so the disk backends can hold them all on case-insensitive filesystems (macOS).
async fn sorted_by_bytes(store: impl BlobStore) {
    for key in ["p/b", "p/_", "p/D", "p/a/1", "p/C"] {
        store.put(&k(key), Bytes::from_static(b".")).await.unwrap();
    }
    assert_eq!(
        names(store.list(&k("p")).await.unwrap()),
        ["p/C", "p/D", "p/_", "p/a/1", "p/b"]
    );
}

/// Deleting the last blob under a prefix leaves an empty directory on disk backends; it
/// must not show up as a key.
async fn empty_directories_are_not_keys(store: impl BlobStore) {
    store
        .put(&k("e/f/g"), Bytes::from_static(b"."))
        .await
        .unwrap();
    store.delete(&k("e/f/g")).await.unwrap();
    assert_eq!(names(store.list(&k("e")).await.unwrap()), [] as [&str; 0]);
    assert_eq!(names(store.list(&k("e/f")).await.unwrap()), [] as [&str; 0]);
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
    list_equals_filtered_full_set,
    partial_segment_matches_siblings_and_subtrees,
    prefix_through_a_blob_is_empty,
    sorted_by_bytes,
    empty_directories_are_not_keys,
);

// LocalFsStore-only behaviour of the narrowed walk.

/// Temporary files are skipped inside matching subdirectories too, not only at the top.
#[tokio::test]
async fn local_skips_temporary_files_in_matching_subtrees() {
    let dir = tempfile::tempdir().unwrap();
    let store = LocalFsStore::open(dir.path()).await.unwrap();
    store
        .put(&k("logs/x/1/a"), Bytes::from_static(b"x"))
        .await
        .unwrap();
    std::fs::write(dir.path().join("logs/x/1/a.9.0.jr-tmp"), b"partial").unwrap();
    std::fs::write(dir.path().join("logs/x/1.9.1.jr-tmp"), b"partial").unwrap();

    assert_eq!(
        names(store.list(&k("logs/x/1")).await.unwrap()),
        ["logs/x/1/a"]
    );
    assert_eq!(
        names(store.list(&k("logs/x")).await.unwrap()),
        ["logs/x/1/a"]
    );
}

/// A file whose name is not a valid key is reported when it matches the prefix, and ignored
/// (never even read) when it does not.
#[tokio::test]
async fn local_corrupt_names_only_matter_inside_the_prefix() {
    let dir = tempfile::tempdir().unwrap();
    let store = LocalFsStore::open(dir.path()).await.unwrap();
    store
        .put(&k("good/a"), Bytes::from_static(b"x"))
        .await
        .unwrap();
    std::fs::create_dir_all(dir.path().join("bad")).unwrap();
    std::fs::write(dir.path().join("bad/has space"), b"x").unwrap();

    assert_eq!(names(store.list(&k("good")).await.unwrap()), ["good/a"]);
    assert!(matches!(
        store.list(&k("bad")).await.unwrap_err(),
        StorageError::CorruptKey(ref name) if name == "bad/has space"
    ));
}

/// A directory outside the prefix that cannot be read does not fail a listing that does not
/// need it (the old full-tree walk failed here).
#[cfg(unix)]
#[tokio::test]
async fn local_unreadable_sibling_outside_prefix_is_not_read() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let store = LocalFsStore::open(dir.path()).await.unwrap();
    store
        .put(&k("open/a"), Bytes::from_static(b"x"))
        .await
        .unwrap();
    store
        .put(&k("locked/b"), Bytes::from_static(b"x"))
        .await
        .unwrap();
    let locked = dir.path().join("locked");
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
    let readable_anyway = std::fs::read_dir(&locked).is_ok(); // e.g. running as root

    let got = store.list(&k("open")).await;
    let failed_inside = store.list(&k("locked")).await;
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();

    assert_eq!(names(got.unwrap()), ["open/a"]);
    if !readable_anyway {
        assert!(matches!(
            failed_inside.unwrap_err(),
            StorageError::Io { .. }
        ));
    }
}
