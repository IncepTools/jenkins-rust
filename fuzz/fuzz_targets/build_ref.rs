//! Build reference and storage key parsing: job names come from clients (gRPC `BuildRef`)
//! and from token payloads, and become storage keys.
//!
//! Oracles:
//! - `BuildRef::new`, `prefix`, `Key::new` and `Key::join` never panic;
//! - a valid prefix is `logs/<hex(job)>/<number>` and decodes back to the job name, so two
//!   different builds never share a storage prefix;
//! - every key the store derives from a valid prefix (manifest, segments) is itself valid.
#![no_main]

use jr_logd::BuildRef;
use jr_storage::Key;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|input: (&str, u64, &str)| {
    let (job, number, raw_key) = input;

    // Arbitrary text as a storage key and as a key suffix.
    if let Ok(key) = Key::new(raw_key) {
        assert_eq!(key.as_str(), raw_key);
        let _ = key.join(raw_key);
    }

    let Ok(build) = BuildRef::new(job, number) else {
        assert!(job.is_empty(), "non-empty job rejected");
        return;
    };
    assert_eq!(build.job(), job);
    assert_eq!(build.number(), number);
    let Ok(prefix) = build.prefix() else {
        return;
    };

    let text = prefix.as_str();
    let rest = text
        .strip_prefix("logs/")
        .expect("prefix starts with logs/");
    let (hex, num) = rest
        .rsplit_once('/')
        .expect("prefix has a number component");
    assert_eq!(num, number.to_string());
    assert_eq!(
        unhex(hex).as_deref(),
        Some(job.as_bytes()),
        "prefix does not encode the job"
    );

    // Keys the log store derives from the prefix must stay valid.
    for suffix in ["manifest.json", "seg-000000.zst", "seg-999999.zst"] {
        assert!(
            prefix.join(suffix).is_ok(),
            "derived key {text}/{suffix} invalid"
        );
    }
});

fn unhex(text: &str) -> Option<Vec<u8>> {
    if text.len() % 2 != 0 {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok())
        .collect()
}
