//! `LocalFsStore` behaviour when the disk does not cooperate: every failure is an
//! `StorageError::Io` naming the path, never a panic, and a failed write leaves no
//! temporary file behind.

// Test failures report by panicking.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use bytes::Bytes;
use jr_storage::{BlobStore, Key, LocalFsStore, StorageError};

fn k(s: &str) -> Key {
    Key::new(s).unwrap()
}

fn assert_io(err: &StorageError) {
    assert!(
        matches!(err, StorageError::Io { .. }),
        "expected StorageError::Io, got {err:?}"
    );
}

#[tokio::test]
async fn open_under_a_regular_file_fails() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("not-a-dir");
    std::fs::write(&file, b"x").unwrap();

    assert_io(&LocalFsStore::open(file.join("store")).await.unwrap_err());
}

#[tokio::test]
async fn put_when_parent_is_a_file_fails() {
    let dir = tempfile::tempdir().unwrap();
    let store = LocalFsStore::open(dir.path()).await.unwrap();
    store
        .put(&k("a"), Bytes::from_static(b"file"))
        .await
        .unwrap();

    // "a" is a file, so "a/b" has no directory to live in.
    assert_io(
        &store
            .put(&k("a/b"), Bytes::from_static(b"x"))
            .await
            .unwrap_err(),
    );
}

#[tokio::test]
async fn put_over_a_directory_fails_and_cleans_up() {
    let dir = tempfile::tempdir().unwrap();
    let store = LocalFsStore::open(dir.path()).await.unwrap();
    store
        .put(&k("d/inner"), Bytes::from_static(b"x"))
        .await
        .unwrap();

    // "d" is a directory, so renaming the temporary file onto it fails.
    assert_io(
        &store
            .put(&k("d"), Bytes::from_static(b"y"))
            .await
            .unwrap_err(),
    );

    // The temporary file was removed, and the existing data is untouched.
    let names: Vec<String> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, ["d"]);
    assert_eq!(
        store.get(&k("d/inner")).await.unwrap().as_deref(),
        Some(&b"x"[..])
    );
}

#[tokio::test]
async fn get_and_delete_of_a_directory_fail() {
    let dir = tempfile::tempdir().unwrap();
    let store = LocalFsStore::open(dir.path()).await.unwrap();
    store
        .put(&k("d/inner"), Bytes::from_static(b"x"))
        .await
        .unwrap();

    assert_io(&store.get(&k("d")).await.unwrap_err());
    assert_io(&store.delete(&k("d")).await.unwrap_err());
}

#[tokio::test]
async fn list_skips_leftover_temporary_files() {
    let dir = tempfile::tempdir().unwrap();
    let store = LocalFsStore::open(dir.path()).await.unwrap();
    store
        .put(&k("logs/a"), Bytes::from_static(b"x"))
        .await
        .unwrap();
    // What a crash between write and rename leaves behind (the reserved ".jr-tmp" suffix).
    std::fs::write(dir.path().join("logs/a.123.0.jr-tmp"), b"partial").unwrap();

    assert_eq!(store.list(&k("logs")).await.unwrap(), [k("logs/a")]);
}

#[tokio::test]
async fn list_after_root_removed_is_empty() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("store");
    let store = LocalFsStore::open(&root).await.unwrap();
    std::fs::remove_dir(&root).unwrap();

    assert_eq!(store.list(&k("any")).await.unwrap(), Vec::<Key>::new());
}
