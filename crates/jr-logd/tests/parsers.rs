//! Parsers never panic on hostile input (security checklist, docs/08 §8.5). These property
//! tests run on stable with every `cargo test`; the coverage-guided `cargo fuzz` targets in
//! `fuzz/` (nightly) go deeper on the same parsers: write tokens, and manifests read back from
//! storage.

// Test failures report by panicking.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use bytes::Bytes;
use jr_logd::{BuildRef, LogStore, LogStoreOptions, TokenKey, TokenSigner};
use jr_storage::{BlobStore, Key, MemoryStore};
use proptest::prelude::*;

fn signer() -> TokenSigner {
    TokenSigner::new(TokenKey::new(&[9; 32]).unwrap())
}

proptest! {
    #[test]
    fn token_verify_never_panics(text in any::<String>(), now in any::<u64>()) {
        let _ = signer().verify(&text, now);
    }

    #[test]
    fn token_like_input_never_panics(
        job in "[0-9a-f]{0,40}",
        number in "[0-9]{0,25}",
        expiry in "[0-9]{0,25}",
        mac in "[0-9a-fA-F]{0,70}",
    ) {
        let text = format!("v1.{job}.{number}.{expiry}.{mac}");
        prop_assert!(signer().verify(&text, 0).is_err(), "forged token accepted: {}", text);
    }

    #[test]
    fn manifest_parse_never_panics(data in prop::collection::vec(any::<u8>(), 0..512)) {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let backend = MemoryStore::new();
            let logs = LogStore::new(backend.clone(), LogStoreOptions::default());
            let b = BuildRef::new("job", 1).unwrap();
            let key = Key::new(format!("{}/manifest.json", b.prefix().unwrap())).unwrap();
            backend.put(&key, Bytes::from(data)).await.unwrap();
            let _ = logs.manifest(&b).await;
            let _ = logs.read(&b, 0, 100).await;
        });
    }
}
