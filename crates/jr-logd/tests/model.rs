//! Property test: for any sequence of appends and any segment size, every range read returns
//! exactly the bytes of a plain `Vec<u8>` model. This is the core "no functional change"
//! guarantee for console logs.
//!
//! Case count: `PROPTEST_CASES` (default 256). `make quick` uses fewer, `make nightly` many more.
//! Failing cases are saved under `proptest-regressions/` and must be committed, so the same
//! case is re-checked forever.

// Test failures report by panicking.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use jr_logd::{BuildRef, LogStore, LogStoreOptions};
use jr_storage::MemoryStore;
use proptest::prelude::*;

fn chunks() -> impl Strategy<Value = Vec<Vec<u8>>> {
    prop::collection::vec(prop::collection::vec(any::<u8>(), 0..300), 0..20)
}

fn reads() -> impl Strategy<Value = Vec<(u64, usize)>> {
    prop::collection::vec((0u64..7000, 0usize..3000), 1..10)
}

proptest! {
    #[test]
    fn reads_match_model(chunks in chunks(), segment_size in 1usize..500, reads in reads(), flush_every in 1usize..5) {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let logs = LogStore::new(MemoryStore::new(), LogStoreOptions { segment_size, compression_level: 1 });
            let b = BuildRef::new("job", 1).unwrap();
            let mut model = Vec::new();
            let mut w = logs.open_writer(&b).await.unwrap();
            for (i, c) in chunks.iter().enumerate() {
                model.extend_from_slice(c);
                w.append(c).await.unwrap();
                if i % flush_every == 0 {
                    w.flush().await.unwrap();
                }
            }
            let manifest = w.close().await.unwrap();
            prop_assert_eq!(manifest.total_len, model.len() as u64);

            for (offset, limit) in reads {
                let got = logs.read(&b, offset, limit).await.unwrap();
                let start = usize::try_from(offset).unwrap().min(model.len());
                let end = start.saturating_add(limit).min(model.len());
                prop_assert_eq!(&got[..], &model[start..end]);
            }
            Ok(())
        })?;
    }
}
