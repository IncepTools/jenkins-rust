//! Id validation and the storage key layout (rule R7: validate at the boundary).

// Test failures report by panicking.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use jr_fingerprints::{FingerprintError, FingerprintId};
use proptest::prelude::*;

const ID: &str = "0123456789abcdef0123456789abcdef";

#[test]
fn accepts_lowercase_md5_hex() {
    let id = FingerprintId::parse(ID).unwrap();
    assert_eq!(id.as_str(), ID);
    assert_eq!(id.to_string(), ID);
}

#[test]
fn key_mirrors_jenkins_sharding() {
    // FileFingerprintStorage: fingerprints/<id[0..2]>/<id[2..4]>/<id[4..]>.xml
    let id = FingerprintId::parse("d41d8cd98f00b204e9800998ecf8427e").unwrap();
    assert_eq!(
        id.key().unwrap().as_str(),
        "fp/d4/1d/d41d8cd98f00b204e9800998ecf8427e"
    );
}

#[test]
fn rejects_everything_else() {
    let bad = [
        "",
        "0123456789abcdef0123456789abcde",   // 31
        "0123456789abcdef0123456789abcdef0", // 33
        "0123456789ABCDEF0123456789ABCDEF",  // upper case
        "0123456789abcdef0123456789abcdeg",  // not hex
        "../../../../../../../../etc/pass",  // 32 characters, traversal
        "0123456789abcdef/123456789abcdef",
        "0123456789abcdef 0123456789abcde",
        "0123456789abcdef\n123456789abcdef",
        "é123456789abcdef0123456789abcde", // 32 bytes, non-ASCII
    ];
    for id in bad {
        let err = FingerprintId::parse(id).unwrap_err();
        assert!(matches!(err, FingerprintError::InvalidId(_)), "{id:?}");
    }
}

#[test]
fn error_message_is_bounded() {
    let long = "x".repeat(100_000);
    let msg = FingerprintId::parse(&long).unwrap_err().to_string();
    assert!(msg.len() < 300, "{} bytes", msg.len());
}

proptest! {
    #[test]
    fn any_32_lowercase_hex_is_valid(id in "[0-9a-f]{32}") {
        let parsed = FingerprintId::parse(&id).unwrap();
        let key = parsed.key().unwrap();
        prop_assert_eq!(key.as_str(), format!("fp/{}/{}/{}", &id[..2], &id[2..4], id));
    }

    #[test]
    fn anything_else_is_rejected(id in ".{0,64}") {
        let valid = id.len() == 32 && id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
        prop_assert_eq!(FingerprintId::parse(&id).is_ok(), valid);
    }
}
