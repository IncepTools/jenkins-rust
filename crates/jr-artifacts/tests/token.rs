//! Write tokens: scoped to one build, expiring, and bound to this service's key.

// Test failures report by panicking.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use jr_artifacts::{BuildRef, TokenError, TokenKey, TokenSigner};

fn signer(byte: u8) -> TokenSigner {
    TokenSigner::new(TokenKey::new(&[byte; 32]).unwrap())
}

#[test]
fn token_is_scoped_to_its_build() {
    let s = signer(1);
    let b = BuildRef::new("folder/job", 7).unwrap();
    let t = s.issue(&b, 1_000);
    assert_eq!(s.verify(&t, 999).unwrap(), b);
    let other = s.issue(&BuildRef::new("folder/job", 8).unwrap(), 1_000);
    assert_ne!(s.verify(&other, 0).unwrap(), b);
    // Moving the token to another build breaks the signature.
    let forged = t.replacen(".7.", ".8.", 1);
    assert_eq!(s.verify(&forged, 0), Err(TokenError::BadSignature));
}

#[test]
fn token_expires() {
    let s = signer(1);
    let t = s.issue(&BuildRef::new("j", 1).unwrap(), 100);
    assert!(s.verify(&t, 99).is_ok());
    assert_eq!(s.verify(&t, 100), Err(TokenError::Expired));
    assert_eq!(s.verify(&t, u64::MAX), Err(TokenError::Expired));
}

#[test]
fn token_from_another_key_or_garbage_rejected() {
    let t = signer(1).issue(&BuildRef::new("j", 1).unwrap(), 100);
    assert_eq!(signer(2).verify(&t, 0), Err(TokenError::BadSignature));
    for bad in ["", "v1", "v1.zz.1.1.00", &"a".repeat(5000)] {
        assert_eq!(signer(1).verify(bad, 0), Err(TokenError::Malformed));
    }
}
