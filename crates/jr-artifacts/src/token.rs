//! Write tokens for `Upload`: HMAC-SHA256 signed, scoped to one build, with an expiry.
//!
//! Copied from `jr-logd` (same format and checks) with its own domain string, so a `jr-logd`
//! token never verifies here even when both services share a key.
//!
//! Token text: `v1.<hex(job)>.<build number>.<expiry, unix seconds>.<hex(mac)>`.
//! The MAC covers a fixed domain string, the length-prefixed job name, the build number and
//! the expiry, so no part can be changed or moved to another build without the key.

use std::fmt;

use hmac::{Hmac, Mac};
use sha2::Sha256;

use crate::BuildRef;

type HmacSha256 = Hmac<Sha256>;

/// Domain separation: a MAC for any other purpose never verifies as a write token.
const DOMAIN: &[u8] = b"jr-artifacts/write-token/v1";
const VERSION: &str = "v1";
/// Upper bound on token text, checked before any parsing (R4).
const MAX_TOKEN_LEN: usize = 4096;
/// SHA-256 output size.
const MAC_LEN: usize = 32;

/// Secret key for signing write tokens. Its `Debug` output never shows the key.
///
/// It holds a keyed HMAC state, ready to clone for each token.
#[derive(Clone)]
pub struct TokenKey(HmacSha256);

/// Errors creating a [`TokenKey`].
#[derive(Debug, thiserror::Error)]
pub enum TokenKeyError {
    /// The key is shorter than [`TokenKey::MIN_LEN`] bytes.
    #[error("token key has {0} bytes; at least {min} are required", min = TokenKey::MIN_LEN)]
    TooShort(usize),
    /// The HMAC implementation rejected the key.
    #[error("token key is not usable for HMAC-SHA256")]
    Invalid,
    /// The operating system's random number generator failed.
    #[error("cannot generate a random token key: {0}")]
    Random(String),
}

impl TokenKey {
    /// Minimum key length in bytes (the HMAC-SHA256 output size).
    pub const MIN_LEN: usize = 32;

    /// Uses `bytes` as the key. Fails if it is shorter than [`Self::MIN_LEN`].
    pub fn new(bytes: &[u8]) -> Result<Self, TokenKeyError> {
        if bytes.len() < Self::MIN_LEN {
            return Err(TokenKeyError::TooShort(bytes.len()));
        }
        HmacSha256::new_from_slice(bytes)
            .map(Self)
            .map_err(|_| TokenKeyError::Invalid)
    }

    /// Generates a random 32-byte key from the operating system.
    pub fn random() -> Result<Self, TokenKeyError> {
        let mut bytes = vec![0u8; Self::MIN_LEN];
        getrandom::fill(&mut bytes).map_err(|e| TokenKeyError::Random(e.to_string()))?;
        Self::new(&bytes)
    }
}

impl fmt::Debug for TokenKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("TokenKey(<redacted>)")
    }
}

/// Why a write token was rejected. All of these map to gRPC `UNAUTHENTICATED`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum TokenError {
    /// The token is not in the expected format.
    #[error("write token is malformed")]
    Malformed,
    /// The signature does not match: wrong key, or the token was changed.
    #[error("write token signature is invalid")]
    BadSignature,
    /// The token's expiry time has passed.
    #[error("write token has expired")]
    Expired,
}

/// Issues and verifies write tokens with one [`TokenKey`].
#[derive(Debug, Clone)]
pub struct TokenSigner {
    key: TokenKey,
}

impl TokenSigner {
    /// Creates a signer for `key`.
    pub fn new(key: TokenKey) -> Self {
        Self { key }
    }

    /// Issues a token for `build` that expires at `expires` (unix seconds).
    pub fn issue(&self, build: &BuildRef, expires: u64) -> String {
        let mac = self.mac(build.job(), build.number(), expires);
        format!(
            "{VERSION}.{}.{}.{expires}.{}",
            hex(build.job().as_bytes()),
            build.number(),
            hex(&mac)
        )
    }

    /// Verifies `token` at time `now` (unix seconds) and returns the build it is scoped to.
    ///
    /// The signature is checked in constant time before the expiry, so a forged token never
    /// reveals whether it would have expired.
    pub fn verify(&self, token: &str, now: u64) -> Result<BuildRef, TokenError> {
        if token.len() > MAX_TOKEN_LEN {
            return Err(TokenError::Malformed);
        }
        let mut parts = token.split('.');
        let (Some(version), Some(job), Some(number), Some(expires), Some(mac), None) = (
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
        ) else {
            return Err(TokenError::Malformed);
        };
        if version != VERSION {
            return Err(TokenError::Malformed);
        }
        let job = unhex(job).ok_or(TokenError::Malformed)?;
        let job = String::from_utf8(job).map_err(|_| TokenError::Malformed)?;
        let number: u64 = number.parse().map_err(|_| TokenError::Malformed)?;
        let expires: u64 = expires.parse().map_err(|_| TokenError::Malformed)?;
        let mac = unhex(mac).ok_or(TokenError::Malformed)?;
        if mac.len() != MAC_LEN {
            return Err(TokenError::Malformed);
        }

        let mut expected = self.key.0.clone();
        feed(&mut expected, &job, number, expires);
        // `verify_slice` compares in constant time.
        expected
            .verify_slice(&mac)
            .map_err(|_| TokenError::BadSignature)?;
        if now >= expires {
            return Err(TokenError::Expired);
        }
        BuildRef::new(job, number).map_err(|_| TokenError::Malformed)
    }

    fn mac(&self, job: &str, number: u64, expires: u64) -> Vec<u8> {
        let mut mac = self.key.0.clone();
        feed(&mut mac, job, number, expires);
        mac.finalize().into_bytes().to_vec()
    }
}

fn feed(mac: &mut HmacSha256, job: &str, number: u64, expires: u64) {
    mac.update(DOMAIN);
    mac.update(&(job.len() as u64).to_be_bytes());
    mac.update(job.as_bytes());
    mac.update(&number.to_be_bytes());
    mac.update(&expires.to_be_bytes());
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        // Both nibbles are below 16, so `from_digit` always succeeds.
        out.push(char::from_digit(u32::from(b >> 4), 16).unwrap_or('0'));
        out.push(char::from_digit(u32::from(b & 0x0f), 16).unwrap_or('0'));
    }
    out
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    let bytes = text.as_bytes();
    if bytes.len() % 2 != 0 {
        return None;
    }
    bytes
        .chunks_exact(2)
        .map(|pair| match pair {
            [hi, lo] => Some(nibble(*hi)? << 4 | nibble(*lo)?),
            _ => None,
        })
        .collect()
}

fn nibble(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn signer(byte: u8) -> TokenSigner {
        TokenSigner::new(TokenKey::new(&[byte; 32]).unwrap())
    }

    #[test]
    fn roundtrip() {
        let s = signer(1);
        let b = BuildRef::new("folder/job ü", 7).unwrap();
        let t = s.issue(&b, 100);
        assert_eq!(s.verify(&t, 99).unwrap(), b);
    }

    #[test]
    fn expired_rejected() {
        let s = signer(1);
        let t = s.issue(&BuildRef::new("j", 1).unwrap(), 100);
        assert_eq!(s.verify(&t, 100), Err(TokenError::Expired));
    }

    #[test]
    fn other_key_rejected() {
        let t = signer(1).issue(&BuildRef::new("j", 1).unwrap(), 100);
        assert_eq!(signer(2).verify(&t, 0), Err(TokenError::BadSignature));
    }

    #[test]
    fn changed_build_rejected() {
        let s = signer(1);
        let t = s.issue(&BuildRef::new("j", 1).unwrap(), 100);
        let forged = t.replacen(".1.", ".2.", 1);
        assert_ne!(t, forged);
        assert_eq!(s.verify(&forged, 0), Err(TokenError::BadSignature));
    }

    #[test]
    fn garbage_rejected() {
        let s = signer(1);
        for bad in ["", "v1", "v1.zz.1.1.00", "v2.6a.1.1.00", &"a".repeat(5000)] {
            assert_eq!(s.verify(bad, 0), Err(TokenError::Malformed), "{bad:.20}");
        }
    }

    #[test]
    fn short_key_rejected_and_debug_redacted() {
        assert!(matches!(
            TokenKey::new(&[0; 31]),
            Err(TokenKeyError::TooShort(31))
        ));
        let k = TokenKey::random().unwrap();
        assert_eq!(format!("{k:?}"), "TokenKey(<redacted>)");
    }

    #[test]
    fn token_format_is_pinned() {
        let t = signer(0).issue(&BuildRef::new("ab", 3).unwrap(), 10);
        assert!(t.starts_with("v1.6162.3.10."), "{t}");
        assert_eq!(t.len(), "v1.6162.3.10.".len() + 64);
    }
}
