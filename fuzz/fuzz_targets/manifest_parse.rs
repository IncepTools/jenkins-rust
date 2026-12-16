//! Manifest parser and validator: manifests are read back from shared storage, which another
//! process (or an attacker with bucket access) may have written.
//!
//! Oracles:
//! - parsing, `validate` and `overlapping` never panic on arbitrary bytes;
//! - a manifest that validates survives a serialize/parse round trip unchanged;
//! - the `LogStore` read path over such bytes (manifest, read, open-for-append) returns an
//!   error or data, never a panic, and never returns more bytes than asked for.
#![no_main]

use bytes::Bytes;
use jr_logd::{BuildRef, LogStore, LogStoreOptions, Manifest};
use jr_storage::{BlobStore, MemoryStore};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(manifest) = serde_json::from_slice::<Manifest>(data) {
        if manifest.validate().is_ok() {
            let text = serde_json::to_vec(&manifest).expect("manifest serializes");
            let back: Manifest = serde_json::from_slice(&text).expect("round trip parses");
            assert_eq!(back, manifest);
            let end = manifest.total_len;
            for s in manifest.overlapping(0, end) {
                assert!(s.start < end);
            }
        }
    }

    let Ok(rt) = tokio::runtime::Builder::new_current_thread().build() else {
        return;
    };
    rt.block_on(async {
        let backend = MemoryStore::new();
        let logs = LogStore::new(backend.clone(), LogStoreOptions::default());
        let Ok(build) = BuildRef::new("job", 1) else {
            return;
        };
        let Ok(key) = build.prefix().and_then(|p| Ok(p.join("manifest.json")?)) else {
            return;
        };
        if backend
            .put(&key, Bytes::copy_from_slice(data))
            .await
            .is_err()
        {
            return;
        }
        let _ = logs.manifest(&build).await;
        if let Ok(bytes) = logs.read(&build, 0, 64).await {
            assert!(bytes.len() <= 64, "read returned more than the limit");
        }
        let _ = logs.open_writer(&build).await;
    });
});
