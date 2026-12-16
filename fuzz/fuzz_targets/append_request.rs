//! Append handling: the Append stream is the one RPC an untrusted build agent drives, message
//! by message. The target decodes a sequence of length-delimited `AppendRequest` protobufs,
//! applies the service's rules (token in the first message, per-message size cap, empty
//! messages ignored) and appends to a `LogStore` with tiny segments so every message crosses
//! segment and flush boundaries.
//!
//! The fuzzer cannot forge a token, so an empty token in the first message is replaced by a
//! genuine one; any other token must be rejected.
//!
//! Oracles:
//! - protobuf decoding, token checks and appends never panic;
//! - after close, the stored log is exactly the concatenation of the accepted messages, and
//!   the manifest validates.
#![no_main]

use jr_logd::{BuildRef, LogStore, LogStoreOptions, TokenKey, TokenSigner};
use jr_proto::logd::v1 as pb;
use jr_storage::MemoryStore;
use libfuzzer_sys::fuzz_target;
use prost::Message;

/// Small enough that the fuzzer hits the cap, like `max_append_message_bytes` does in service.
const MAX_MESSAGE: usize = 512;
/// Bounds the work per input.
const MAX_MESSAGES: usize = 64;

fuzz_target!(|data: &[u8]| {
    let Some((&shape, mut rest)) = data.split_first() else {
        return;
    };
    let mut messages = Vec::new();
    while !rest.is_empty() && messages.len() < MAX_MESSAGES {
        match pb::AppendRequest::decode_length_delimited(&mut rest) {
            Ok(m) => messages.push(m),
            Err(_) => break,
        }
    }
    let Some(first) = messages.first() else {
        return;
    };

    let Ok(key) = TokenKey::new(&[3; 32]) else {
        return;
    };
    let signer = TokenSigner::new(key);
    let Ok(build) = BuildRef::new("fuzz/job", 1) else {
        return;
    };
    let now = 1_000;
    let token = if first.write_token.is_empty() {
        signer.issue(&build, now + 60)
    } else {
        first.write_token.clone()
    };
    let Ok(verified) = signer.verify(&token, now) else {
        return;
    };
    assert_eq!(verified, build, "token verified to a different build");
    if messages.iter().any(|m| m.data.len() > MAX_MESSAGE) {
        // The service rejects the stream at the oversized message (RESOURCE_EXHAUSTED).
        return;
    }

    let Ok(rt) = tokio::runtime::Builder::new_current_thread().build() else {
        return;
    };
    rt.block_on(async {
        let options = LogStoreOptions {
            segment_size: usize::from(shape % 32) + 1,
            compression_level: 1,
        };
        let logs = LogStore::new(MemoryStore::new(), options);
        let mut writer = logs.open_writer(&build).await.expect("open writer");
        let mut expected = Vec::new();
        for (i, m) in messages.iter().enumerate() {
            if m.data.is_empty() {
                continue;
            }
            writer.append(&m.data).await.expect("append");
            expected.extend_from_slice(&m.data);
            if shape & 0x80 != 0 && i % 3 == 0 {
                writer.flush().await.expect("flush");
            }
        }
        let manifest = writer.close().await.expect("close");
        manifest.validate().expect("closed manifest validates");
        assert_eq!(manifest.total_len, expected.len() as u64);
        let stored = logs
            .read(&build, 0, expected.len().max(1))
            .await
            .expect("read back");
        assert_eq!(
            &stored[..],
            &expected[..],
            "stored log differs from appended bytes"
        );
    });
});
