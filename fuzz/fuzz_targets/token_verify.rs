//! Write-token parser: `TokenSigner::verify` sees whatever a client sends in the first Append
//! message. It must never panic, and must never accept a token it did not issue.
//!
//! Oracles:
//! - arbitrary text with an arbitrary clock never panics;
//! - an accepted token carries exactly the MAC the signer computes for its fields (the fuzzer
//!   cannot forge one);
//! - a token issued for any build the service accepts (valid storage prefix) verifies back to
//!   that build before its expiry, and is rejected as expired from the expiry instant on.
#![no_main]

use jr_logd::{BuildRef, TokenError, TokenKey, TokenSigner};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|input: (&str, u64, &str, u64, u64)| {
    let (text, now, job, number, expiry) = input;
    let Ok(key) = TokenKey::new(&[7; 32]) else {
        return;
    };
    let signer = TokenSigner::new(key);

    // Hostile text: any outcome but Ok is fine; Ok must mean a genuine MAC.
    if let Ok(build) = signer.verify(text, now) {
        let fields: Vec<&str> = text.split('.').collect();
        let expires: u64 = fields
            .get(3)
            .and_then(|s| s.parse().ok())
            .expect("accepted token has a numeric expiry");
        let reissued = signer.issue(&build, expires);
        let mac = |t: &str| t.rsplit('.').next().map(str::to_ascii_lowercase);
        assert_eq!(mac(&reissued), mac(text), "verify accepted a forged MAC");
    }

    // Round trip for any build the service would accept (`parse_build` checks the prefix).
    let Ok(build) = BuildRef::new(job, number) else {
        return;
    };
    if build.prefix().is_err() {
        return;
    }
    let token = signer.issue(&build, expiry);
    if let Some(before) = expiry.checked_sub(1) {
        match signer.verify(&token, before) {
            Ok(back) => assert_eq!(back, build, "token verified to a different build"),
            Err(e) => panic!("fresh token rejected: {e}"),
        }
    }
    assert!(
        matches!(signer.verify(&token, expiry), Err(TokenError::Expired)),
        "token accepted at or after its expiry"
    );
});
